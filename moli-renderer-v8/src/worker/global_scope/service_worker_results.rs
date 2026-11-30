//! Service Worker API pending payloads and result delivery.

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
    Claim,
}

impl WorkerGlobalState {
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

pub(in crate::worker) fn drain_service_worker_client_query_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerClientQueryResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_client_queries
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending.resolver);
    match pending.query_type {
        PendingServiceWorkerClientQueryType::Claim => {
            let _ = resolver.resolve(scope, v8::undefined(scope).into());
        }
        PendingServiceWorkerClientQueryType::Get => {
            let value = result
                .clients
                .into_iter()
                .next()
                .and_then(|client| build_service_worker_client_object_from_snapshot(scope, &client))
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::undefined(scope).into());
            let _ = resolver.resolve(scope, value);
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
            let _ = resolver.resolve(scope, array.into());
        }
    }
}

pub(in crate::worker) fn drain_service_worker_client_navigate_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerClientNavigateResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_client_navigates
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(Some(client)) => {
            let value = build_service_worker_client_object_from_snapshot(scope, &client)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = resolver.resolve(scope, value);
        }
        Ok(None) => {
            let _ = resolver.resolve(scope, v8::null(scope).into());
        }
        Err(error) => match error {
            ServiceWorkerClientNavigateError::TypeError(message) => {
                let Some(message) = v8_string(scope, &message) else {
                    let _ = resolver.reject(scope, v8::undefined(scope).into());
                    return;
                };
                let error = v8::Exception::type_error(scope, message);
                let _ = resolver.reject(scope, error);
            }
        },
    }
}

pub(in crate::worker) fn drain_service_worker_client_focus_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerClientFocusResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_client_focuses
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(client) => {
            let value = build_service_worker_client_object_from_snapshot(scope, &client)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = resolver.resolve(scope, value);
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
            let _ = resolver.reject(scope, reason);
        }
        ServiceWorkerClientFocusError::TypeError(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let reason = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, reason);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_clients_open_window_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerClientsOpenWindowResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_clients_open_windows
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(Some(client)) => {
            let value = build_service_worker_client_object_from_snapshot(scope, &client)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = resolver.resolve(scope, value);
        }
        Ok(None) => {
            let _ = resolver.resolve(scope, v8::null(scope).into());
        }
        Err(error) => match error {
            ServiceWorkerClientsOpenWindowError::TypeError(message) => {
                let Some(message) = v8_string(scope, &message) else {
                    let _ = resolver.reject(scope, v8::undefined(scope).into());
                    return;
                };
                let error = v8::Exception::type_error(scope, message);
                let _ = resolver.reject(scope, error);
            }
        },
    }
}

pub(in crate::worker) fn drain_service_worker_show_notification_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerShowNotificationResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_show_notifications
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(()) => {
            let _ = resolver.resolve(scope, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_get_notifications_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerGetNotificationsResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_get_notifications
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    let notifications = match result.result {
        Ok(notifications) => notifications,
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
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
    let _ = resolver.resolve(scope, array.into());
}

pub(in crate::worker) fn drain_service_worker_registration_update_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerRegistrationUpdateResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_registration_updates
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending.resolver);
    match result.result {
        Ok(()) => {
            let registration = v8::Local::new(scope, &pending.registration);
            let _ = resolver.resolve(scope, registration.into());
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
            let _ = resolver.reject(scope, reason);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_sync_registration_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerSyncRegistrationResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_sync_registrations
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(()) => {
            let _ = resolver.resolve(scope, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_sync_get_tags_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerSyncGetTagsResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_sync_get_tags
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(tags) => {
            let array = v8::Array::new(scope, tags.len() as i32);
            for (index, tag) in tags.iter().enumerate() {
                if let Some(value) = v8_string(scope, tag) {
                    let _ = array.set_index(scope, index as u32, value.into());
                }
            }
            let _ = resolver.resolve(scope, array.into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_periodic_sync_registration_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerPeriodicSyncRegistrationResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_periodic_sync_registrations
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(()) => {
            let _ = resolver.resolve(scope, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_periodic_sync_get_tags_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerPeriodicSyncGetTagsResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_periodic_sync_get_tags
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(tags) => {
            let array = v8::Array::new(scope, tags.len() as i32);
            for (index, tag) in tags.iter().enumerate() {
                if let Some(value) = v8_string(scope, tag) {
                    let _ = array.set_index(scope, index as u32, value.into());
                }
            }
            let _ = resolver.resolve(scope, array.into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_periodic_sync_unregistration_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: crate::runtime::ServiceWorkerPeriodicSyncUnregistrationResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_periodic_sync_unregistrations
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(()) => {
            let _ = resolver.resolve(scope, v8::undefined(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_push_subscribe_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerPushSubscribeResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_push_subscriptions
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(subscription) => {
            let value = build_service_worker_push_subscription_object(scope, &subscription)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = resolver.resolve(scope, value);
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_push_get_subscription_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerPushGetSubscriptionResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_push_get_subscriptions
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(Some(subscription)) => {
            let value = build_service_worker_push_subscription_object(scope, &subscription)
                .map(v8::Local::into)
                .unwrap_or_else(|| v8::null(scope).into());
            let _ = resolver.resolve(scope, value);
        }
        Ok(None) => {
            let _ = resolver.resolve(scope, v8::null(scope).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

pub(in crate::worker) fn drain_service_worker_push_unsubscribe_result(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    result: ServiceWorkerPushUnsubscribeResult,
) {
    let Some(pending) = state
        .borrow_mut()
        .pending_service_worker_push_unsubscriptions
        .take_request(result.request_id)
    else {
        return;
    };
    let resolver = v8::Local::new(scope, &pending);
    match result.result {
        Ok(unsubscribed) => {
            let _ = resolver.resolve(scope, v8::Boolean::new(scope, unsubscribed).into());
        }
        Err(message) => {
            let Some(message) = v8_string(scope, &message) else {
                let _ = resolver.reject(scope, v8::undefined(scope).into());
                return;
            };
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}
