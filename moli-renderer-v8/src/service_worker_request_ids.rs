//! Request identities for Window and Worker Service Worker promises.
//!
//! A key belongs to its issuing Page or Worker run. Completion routes still
//! carry the owner identity needed to locate that ledger.

slotmap::new_key_type! {
    pub(crate) struct ServiceWorkerRegistrationRequestId;
    pub(crate) struct ServiceWorkerReadyRequestId;
    pub(crate) struct ServiceWorkerUnregisterRequestId;
    pub(crate) struct ServiceWorkerSkipWaitingRequestId;
    pub(crate) struct ServiceWorkerClientQueryRequestId;
    pub(crate) struct ServiceWorkerClientNavigateRequestId;
    pub(crate) struct ServiceWorkerClientFocusRequestId;
    pub(crate) struct ServiceWorkerClientsOpenWindowRequestId;
    pub(crate) struct ServiceWorkerRegistrationUpdateRequestId;
    pub(crate) struct ServiceWorkerContainerUpdateRequestId;
    pub(crate) struct ServiceWorkerRegistrationQueryRequestId;
    pub(crate) struct ServiceWorkerShowNotificationRequestId;
    pub(crate) struct ServiceWorkerGetNotificationsRequestId;
    pub(crate) struct ServiceWorkerSyncRegistrationRequestId;
    pub(crate) struct ServiceWorkerSyncGetTagsRequestId;
    pub(crate) struct ServiceWorkerPeriodicSyncRegistrationRequestId;
    pub(crate) struct ServiceWorkerPeriodicSyncGetTagsRequestId;
    pub(crate) struct ServiceWorkerPeriodicSyncUnregistrationRequestId;
    pub(crate) struct ServiceWorkerPushSubscribeRequestId;
    pub(crate) struct ServiceWorkerPushGetSubscriptionRequestId;
    pub(crate) struct ServiceWorkerPushUnsubscribeRequestId;
}

#[cfg(test)]
pub(crate) fn request_id_for_test<K: slotmap::Key>(slot: u32) -> K {
    K::from(slotmap::KeyData::from_ffi((1 << 32) | u64::from(slot)))
}
