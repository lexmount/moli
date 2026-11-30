//! Service Worker pending promises and result delivery.

use crate::pending_ledger::PendingRequests;
use crate::service_worker_request_ids::{
    ServiceWorkerClientFocusRequestId, ServiceWorkerClientNavigateRequestId,
    ServiceWorkerClientQueryRequestId, ServiceWorkerClientsOpenWindowRequestId,
    ServiceWorkerContainerUpdateRequestId, ServiceWorkerGetNotificationsRequestId,
    ServiceWorkerPeriodicSyncGetTagsRequestId, ServiceWorkerPeriodicSyncRegistrationRequestId,
    ServiceWorkerPeriodicSyncUnregistrationRequestId, ServiceWorkerPushGetSubscriptionRequestId,
    ServiceWorkerPushSubscribeRequestId, ServiceWorkerPushUnsubscribeRequestId,
    ServiceWorkerRegistrationQueryRequestId, ServiceWorkerRegistrationUpdateRequestId,
    ServiceWorkerShowNotificationRequestId, ServiceWorkerSkipWaitingRequestId,
    ServiceWorkerSyncGetTagsRequestId, ServiceWorkerSyncRegistrationRequestId,
    ServiceWorkerUnregisterRequestId,
};

use super::*;

pub(in crate::worker) struct PendingServiceWorkerClientQuery {
    pub(in crate::worker) resolver: v8::Global<v8::PromiseResolver>,
    pub(in crate::worker) query_type: PendingServiceWorkerClientQueryType,
}

pub(in crate::worker) struct PendingServiceWorkerRegistrationUpdate {
    pub(in crate::worker) resolver: v8::Global<v8::PromiseResolver>,
    pub(in crate::worker) registration: v8::Global<v8::Object>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::worker) enum PendingServiceWorkerClientQueryType {
    Get,
    MatchAll,
}

type PendingPromises<I> = PendingRequests<I, v8::Global<v8::PromiseResolver>>;

#[derive(Default)]
pub(in crate::worker) struct PendingServiceWorkerRequests {
    pub(in crate::worker) skip_waiting: PendingPromises<ServiceWorkerSkipWaitingRequestId>,
    pub(in crate::worker) container_updates:
        PendingRequests<ServiceWorkerContainerUpdateRequestId, PendingServiceWorkerUpdate>,
    pub(in crate::worker) unregistrations: PendingPromises<ServiceWorkerUnregisterRequestId>,
    pub(in crate::worker) registration_queries:
        PendingPromises<ServiceWorkerRegistrationQueryRequestId>,
    pub(in crate::worker) client_claims: PendingPromises<ServiceWorkerClientQueryRequestId>,
    pub(in crate::worker) client_queries:
        PendingRequests<ServiceWorkerClientQueryRequestId, PendingServiceWorkerClientQuery>,
    pub(in crate::worker) client_navigations: PendingPromises<ServiceWorkerClientNavigateRequestId>,
    pub(in crate::worker) client_focuses: PendingPromises<ServiceWorkerClientFocusRequestId>,
    pub(in crate::worker) open_windows: PendingPromises<ServiceWorkerClientsOpenWindowRequestId>,
    pub(in crate::worker) registration_updates: PendingRequests<
        ServiceWorkerRegistrationUpdateRequestId,
        PendingServiceWorkerRegistrationUpdate,
    >,
    pub(in crate::worker) show_notifications:
        PendingPromises<ServiceWorkerShowNotificationRequestId>,
    pub(in crate::worker) get_notifications:
        PendingPromises<ServiceWorkerGetNotificationsRequestId>,
    pub(in crate::worker) sync_registrations:
        PendingPromises<ServiceWorkerSyncRegistrationRequestId>,
    pub(in crate::worker) sync_get_tags: PendingPromises<ServiceWorkerSyncGetTagsRequestId>,
    pub(in crate::worker) periodic_sync_registrations:
        PendingPromises<ServiceWorkerPeriodicSyncRegistrationRequestId>,
    pub(in crate::worker) periodic_sync_get_tags:
        PendingPromises<ServiceWorkerPeriodicSyncGetTagsRequestId>,
    pub(in crate::worker) periodic_sync_unregistrations:
        PendingPromises<ServiceWorkerPeriodicSyncUnregistrationRequestId>,
    pub(in crate::worker) push_subscriptions: PendingPromises<ServiceWorkerPushSubscribeRequestId>,
    pub(in crate::worker) push_get_subscriptions:
        PendingPromises<ServiceWorkerPushGetSubscriptionRequestId>,
    pub(in crate::worker) push_unsubscriptions:
        PendingPromises<ServiceWorkerPushUnsubscribeRequestId>,
}

impl PendingServiceWorkerRequests {
    fn has_pending(&self) -> bool {
        !self.skip_waiting.is_empty()
            || !self.container_updates.is_empty()
            || !self.unregistrations.is_empty()
            || !self.registration_queries.is_empty()
            || !self.client_claims.is_empty()
            || !self.client_queries.is_empty()
            || !self.client_navigations.is_empty()
            || !self.client_focuses.is_empty()
            || !self.open_windows.is_empty()
            || !self.registration_updates.is_empty()
            || !self.show_notifications.is_empty()
            || !self.get_notifications.is_empty()
            || !self.sync_registrations.is_empty()
            || !self.sync_get_tags.is_empty()
            || !self.periodic_sync_registrations.is_empty()
            || !self.periodic_sync_get_tags.is_empty()
            || !self.periodic_sync_unregistrations.is_empty()
            || !self.push_subscriptions.is_empty()
            || !self.push_get_subscriptions.is_empty()
            || !self.push_unsubscriptions.is_empty()
    }
}

impl WorkerGlobalState {
    pub(in crate::worker) fn service_worker_requests(
        &mut self,
    ) -> &mut PendingServiceWorkerRequests {
        self.pending_service_worker_requests
            .get_or_insert_with(Box::default)
    }

    pub(in crate::worker) fn has_pending_service_worker_requests(&self) -> bool {
        self.pending_service_worker_requests
            .as_deref()
            .is_some_and(PendingServiceWorkerRequests::has_pending)
    }

    pub(super) fn take_service_worker_request<I: slotmap::Key, P>(
        &mut self,
        request_id: I,
        ledger: impl FnOnce(&mut PendingServiceWorkerRequests) -> &mut PendingRequests<I, P>,
    ) -> Option<P> {
        let requests = self.pending_service_worker_requests.as_deref_mut()?;
        ledger(requests).take_request(request_id)
    }

    pub(in crate::worker) fn consume_service_worker_window_interaction(&mut self) -> bool {
        if self.service_worker_window_interaction_allowed_count == 0 {
            return false;
        }

        self.service_worker_window_interaction_allowed_count = self
            .service_worker_window_interaction_allowed_count
            .saturating_sub(1);

        if let Some((_, pending)) = self
            .pending_service_worker_message_events
            .iter_mut()
            .find(|(_, pending)| pending.window_interaction_allowed)
        {
            pending.window_interaction_allowed = false;
            return true;
        }

        if let Some((_, pending)) = self
            .pending_service_worker_notification_events
            .iter_mut()
            .find(|(_, pending)| pending.window_interaction_allowed)
        {
            pending.window_interaction_allowed = false;
        }

        true
    }
}

pub(in crate::worker) fn drain_service_worker_skip_waiting_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    request_id: ServiceWorkerSkipWaitingRequestId,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(request_id, |requests| &mut requests.skip_waiting)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
}

pub(in crate::worker) fn drain_service_worker_clients_claim_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    request_id: ServiceWorkerClientQueryRequestId,
    claimed: bool,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(request_id, |requests| &mut requests.client_claims)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    if claimed {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    } else {
        let error = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "The Service Worker is not active.",
            "InvalidStateError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
}

pub(in crate::worker) fn drain_service_worker_client_query_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerClientQueryResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| &mut requests.client_queries)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending.resolver);
    match pending.query_type {
        PendingServiceWorkerClientQueryType::Get => {
            let value = result
                .clients
                .into_iter()
                .next()
                .and_then(|client| build_service_worker_client_object_from_snapshot(scope, &client))
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::undefined(scope).into());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        PendingServiceWorkerClientQueryType::MatchAll => {
            let array = v8::Array::new(scope, result.clients.len() as i32);
            for (index, client) in result.clients.iter().enumerate() {
                if let Some(object) =
                    build_service_worker_client_object_from_snapshot(scope, client)
                {
                    let _ = array.set_index(scope, index as u32, object.into());
                }
            }
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, array.into());
        }
    }
}

pub(in crate::worker) fn drain_service_worker_client_navigate_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerClientNavigateResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.client_navigations
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(Some(client)) => {
            let value = build_service_worker_client_object_from_snapshot(scope, &client)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        Ok(None) => {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::null(scope).into());
        }
        Err(error) => match error {
            ServiceWorkerClientNavigateError::TypeError(message) => {
                let Some(message) = v8_string(scope, &message) else {
                    let _ = moli_v8_util::js::pending::reject(
                        scope,
                        resolver,
                        v8::undefined(scope).into(),
                    );
                    return;
                };
                let error = v8::Exception::type_error(scope, message);
                let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
            }
        },
    }
}

pub(in crate::worker) fn drain_service_worker_client_focus_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerClientFocusResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| &mut requests.client_focuses)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(client) => {
            let value = build_service_worker_client_object_from_snapshot(scope, &client)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        Err(error) => {
            reject_service_worker_client_focus_error(scope, resolver, error);
        }
    }
}

fn reject_service_worker_client_focus_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    error: ServiceWorkerClientFocusError,
) {
    match error {
        ServiceWorkerClientFocusError::DomException { name, message } => {
            let reason = worker_dom_exception_value(scope, &message, name);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        }
        ServiceWorkerClientFocusError::TypeError(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let reason = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_clients_open_window_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerClientsOpenWindowResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| &mut requests.open_windows)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(Some(client)) => {
            let value = build_service_worker_client_object_from_snapshot(scope, &client)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        Ok(None) => {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::null(scope).into());
        }
        Err(error) => match error {
            ServiceWorkerClientsOpenWindowError::TypeError(message) => {
                let Some(message) = v8_string(scope, &message) else {
                    let _ = moli_v8_util::js::pending::reject(
                        scope,
                        resolver,
                        v8::undefined(scope).into(),
                    );
                    return;
                };
                let error = v8::Exception::type_error(scope, message);
                let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
            }
        },
    }
}

pub(in crate::worker) fn drain_service_worker_show_notification_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerShowNotificationResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.show_notifications
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(()) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_get_notifications_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerGetNotificationsResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.get_notifications
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    let notifications = match result.result {
        Ok(notifications) => notifications,
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
            return;
        }
    };
    let array = v8::Array::new(scope, notifications.len() as i32);
    for (index, notification) in notifications.iter().enumerate() {
        if let Some(object) =
            crate::context_bootstrap::build_notification_object_from_snapshot(scope, notification)
        {
            let _ = array.set_index(scope, index as u32, object.into());
        }
    }
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, array.into());
}

pub(in crate::worker) fn drain_service_worker_registration_update_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerRegistrationUpdateResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.registration_updates
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending.resolver);
    match result.result {
        Ok(()) => {
            let registration = v8::Local::new(scope, &pending.registration);
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, registration.into());
        }
        Err(error) => {
            let reason = if error.kind.rejects_as_type_error_for_update() {
                match v8_string(scope, &error.message) {
                    Some(message) => v8::Exception::type_error(scope, message),
                    None => v8::undefined(scope).into(),
                }
            } else {
                worker_dom_exception_value(scope, &error.message, error.kind.dom_exception_name())
            };
            let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_sync_registration_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerSyncRegistrationResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.sync_registrations
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(()) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_sync_get_tags_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerSyncGetTagsResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| &mut requests.sync_get_tags)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(tags) => {
            let array = v8::Array::new(scope, tags.len() as i32);
            for (index, tag) in tags.iter().enumerate() {
                if let Some(value) = v8_string(scope, tag) {
                    let _ = array.set_index(scope, index as u32, value.into());
                }
            }
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, array.into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_periodic_sync_registration_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerPeriodicSyncRegistrationResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.periodic_sync_registrations
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(()) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_periodic_sync_get_tags_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerPeriodicSyncGetTagsResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.periodic_sync_get_tags
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(tags) => {
            let array = v8::Array::new(scope, tags.len() as i32);
            for (index, tag) in tags.iter().enumerate() {
                if let Some(value) = v8_string(scope, tag) {
                    let _ = array.set_index(scope, index as u32, value.into());
                }
            }
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, array.into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_periodic_sync_unregistration_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerPeriodicSyncUnregistrationResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.periodic_sync_unregistrations
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(()) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_push_subscribe_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerPushSubscribeResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.push_subscriptions
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(subscription) => {
            let value = build_service_worker_push_subscription_object(scope, &subscription)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_push_get_subscription_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerPushGetSubscriptionResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.push_get_subscriptions
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(Some(subscription)) => {
            let value = build_service_worker_push_subscription_object(scope, &subscription)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        Ok(None) => {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::null(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_push_unsubscribe_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerPushUnsubscribeResult,
) {
    let Some(resolver) = state
        .borrow_mut()
        .take_service_worker_request(result.request_id, |requests| {
            &mut requests.push_unsubscriptions
        })
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &resolver);
    match result.result {
        Ok(unsubscribed) => {
            let _ = moli_v8_util::js::pending::resolve(
                scope,
                resolver,
                v8::Boolean::new(scope, unsubscribed).into(),
            );
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(in crate::worker) struct PendingServiceWorkerUpdate {
    pub(in crate::worker) resolver: v8::Global<v8::PromiseResolver>,
    pub(in crate::worker) registration: Option<v8::Global<v8::Object>>,
}

pub(in crate::worker) fn drain_service_worker_update_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    request_id: ServiceWorkerContainerUpdateRequestId,
    result: Result<
        crate::service_worker_runtime::ServiceWorkerRegistrationSnapshot,
        crate::service_worker_runtime::ServiceWorkerRegistrationError,
    >,
) {
    let Some(pending) = state
        .borrow_mut()
        .take_service_worker_request(request_id, |requests| &mut requests.container_updates)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending.resolver);
    match result {
        Ok(snapshot) => {
            let registration = pending
                .registration
                .as_ref()
                .map(|object| v8::Local::new(scope, object))
                .or_else(|| build_worker_service_worker_registration(scope, &snapshot).ok());
            if let Some(registration) = registration {
                let _ = moli_v8_util::js::pending::resolve(scope, resolver, registration.into());
            }
        }
        Err(error) => {
            let exception = if error.kind.rejects_as_type_error_for_update() {
                let message = v8_string(scope, &error.message)
                    .unwrap_or_else(|| v8str(scope, "ServiceWorker update failed"));
                v8::Exception::type_error(scope, message)
            } else {
                crate::context_bootstrap::new_dom_exception_value(
                    scope,
                    &error.message,
                    error.kind.dom_exception_name(),
                )
            };
            let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_unregister_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    request_id: ServiceWorkerUnregisterRequestId,
    result: Result<bool, crate::service_worker_runtime::ServiceWorkerRegistrationError>,
) {
    let Some(pending) = state
        .borrow_mut()
        .take_service_worker_request(request_id, |requests| &mut requests.unregistrations)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result {
        Ok(removed) => {
            let _ = moli_v8_util::js::pending::resolve(
                scope,
                resolver,
                v8::Boolean::new(scope, removed).into(),
            );
        }
        Err(error) => {
            let exception = crate::context_bootstrap::new_dom_exception_value(
                scope,
                &error.message,
                error.kind.dom_exception_name(),
            );
            let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
        }
    }
}
