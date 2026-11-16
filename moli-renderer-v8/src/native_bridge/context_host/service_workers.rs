use super::{
    OwnerDispatchScope, PageScriptHost, RuntimeObservableContextToken, WindowDocumentOwner,
    WindowExecutionContextIdentity, WorkerOwnerScope,
};
use crate::context_bootstrap::ServiceWorkerWindowObjects;
use crate::frame_owner_model::FrameDocumentTaskOwner;
use crate::pending_ledger::{PendingEntry, PendingLedger};
use crate::runtime::{RendererReservedServiceWorkerClient, ServiceWorkerControlState};
use crate::service_worker_request_ids::{
    ServiceWorkerClientsOpenWindowRequestId, ServiceWorkerReadyRequestId,
    ServiceWorkerRegistrationRequestId, ServiceWorkerUnregisterRequestId,
};
use crate::service_worker_runtime::ServiceWorkerNotificationAction;
use crate::service_worker_runtime::{
    ServiceWorkerClientFrameType, ServiceWorkerClientId, ServiceWorkerClientSnapshot,
    ServiceWorkerClientsOpenWindowError, ServiceWorkerFetchDispatch, ServiceWorkerFetchRequest,
    ServiceWorkerFetchRequestMetadata, ServiceWorkerNavigationPreloadState,
    ServiceWorkerNavigationPreloadStateError, ServiceWorkerPushSubscriptionSnapshot,
    ServiceWorkerRegistrationId, ServiceWorkerRequestDestination, ServiceWorkerUnregisterStart,
    ServiceWorkerUpdateViaCache, ServiceWorkerVersionId,
    ServiceWorkerWindowClientDocument,
};
use crate::structured_clone::V8StructuredClonePayload;
use crate::types::{
    ServiceWorkerControllerChangeCompletion, ServiceWorkerWindowReceiver,
    ServiceWorkerWindowSubscription,
};
use crate::window_document_identity::WindowIdentity;
use crate::worker::{WorkerNetworkPolicy, WorkerScriptKind, WorkerSecureContextPolicy};
use moli_storage_key::MoliStorageKey;
use std::rc::Rc;
use std::sync::Arc;
use url::Url;

mod client_messages;
pub(super) use client_messages::ServiceWorkerClientMessageQueue;

pub(super) fn service_worker_first_party_storage_key(document_url: &Url) -> String {
    moli_storage_key::MoliStorageKey::first_party_from_url(document_url, None)
        .serialized_storage_key()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ServiceWorkerWindowOwner {
    dispatch_scope: OwnerDispatchScope,
    document_owner: WindowDocumentOwner,
}

impl ServiceWorkerWindowOwner {
    pub(crate) fn new(
        dispatch_scope: OwnerDispatchScope,
        document_owner: WindowDocumentOwner,
    ) -> Self {
        Self {
            dispatch_scope,
            document_owner,
        }
    }

    pub(crate) fn dispatch_scope(self) -> OwnerDispatchScope {
        self.dispatch_scope
    }

    #[cfg(test)]
    pub(crate) fn document_owner(self) -> Option<FrameDocumentTaskOwner> {
        self.document_owner.frame_document_owner()
    }

    pub(crate) fn window_document_owner(self) -> WindowDocumentOwner {
        self.document_owner
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ServiceWorkerWindowRequestContext {
    owner: ServiceWorkerWindowOwner,
    document_url: Url,
    storage_key: MoliStorageKey,
}

impl ServiceWorkerWindowRequestContext {
    pub(crate) fn owner(&self) -> ServiceWorkerWindowOwner {
        self.owner
    }

    pub(crate) fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub(crate) fn registration_urls_match_origin(&self, script_url: &Url, scope_url: &Url) -> bool {
        let origin = self.storage_key.origin();
        origin != "null"
            && moli_url::origin_ascii_serialization(script_url) == origin
            && moli_url::origin_ascii_serialization(scope_url) == origin
    }

    fn serialized_storage_key(&self) -> String {
        self.storage_key.serialized_storage_key()
    }

    fn storage_key_top_level_site(&self) -> String {
        self.storage_key.top_level_site().to_owned()
    }
}

pub(super) type ServiceWorkerWindowPending<I, P> = PendingLedger<I, (), P, WindowDocumentOwner>;

pub(crate) struct ServiceWorkerPromiseResolver {
    owner: ServiceWorkerWindowOwner,
    realm: Option<WindowExecutionContextIdentity>,
    pub(crate) context: v8::Global<v8::Context>,
    pub(crate) resolver: v8::Global<v8::PromiseResolver>,
}

pub(crate) struct ServiceWorkerRegistrationResolver {
    pub(crate) promise: ServiceWorkerPromiseResolver,
    pub(crate) container: v8::Global<v8::Object>,
    container_realm: Option<WindowExecutionContextIdentity>,
}

impl ServiceWorkerRegistrationResolver {
    fn belongs_to_realm(&self, token: RuntimeObservableContextToken) -> bool {
        [self.promise.realm, self.container_realm]
            .into_iter()
            .flatten()
            .any(|realm| realm.realm_token() == token)
    }
}

pub(crate) struct PendingServiceWorkerReady {
    request_context: ServiceWorkerWindowRequestContext,
    registration: ServiceWorkerRegistrationResolver,
    attached: bool,
}

struct ServiceWorkerContainerObserver {
    realm: WindowExecutionContextIdentity,
    container: v8::Weak<v8::Object>,
}

pub(super) struct ServiceWorkerWindowEnvironment {
    dispatch_scope: OwnerDispatchScope,
    subscription: Arc<ServiceWorkerWindowSubscription>,
    objects: Rc<ServiceWorkerWindowObjects>,
    containers: Vec<ServiceWorkerContainerObserver>,
}

#[derive(Clone)]
pub(crate) struct PendingServiceWorkerClientsOpenWindowPopup {
    request_id: ServiceWorkerClientsOpenWindowRequestId,
    source_version_id: ServiceWorkerVersionId,
    source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    document_owner: crate::native_bridge::LightweightPopupDocumentOwner,
}

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn register_main_service_worker_client(
        browser_context_runtime: &crate::runtime::RendererBrowserContextRuntime,
        document_url: Url,
        storage_key: String,
        document_owner: FrameDocumentTaskOwner,
        completion_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
        reserved_client_id: Option<ServiceWorkerClientId>,
        retained_window: Option<Arc<ServiceWorkerWindowSubscription>>,
    ) -> ServiceWorkerClientId {
        reserved_client_id
            .filter(|client_id| {
                browser_context_runtime.update_service_worker_client_document_and_page_endpoint(
                    *client_id,
                    document_url.clone().into(),
                    storage_key.clone(),
                    ServiceWorkerClientFrameType::TopLevel,
                    Some(WindowDocumentOwner::Frame(document_owner)),
                    completion_tx.clone(),
                    retained_window.clone(),
                )
            })
            .unwrap_or_else(|| {
                browser_context_runtime.register_service_worker_client(
                    document_url.into(),
                    storage_key,
                    ServiceWorkerClientFrameType::TopLevel,
                    Some(WindowDocumentOwner::Frame(document_owner)),
                    completion_tx,
                    retained_window,
                )
            })
    }

    pub(crate) fn adopt_initial_document_service_worker_client(
        &mut self,
        transition: crate::frame_owner_model::MainDocumentOwnerTransition,
        reserved_client_id: Option<ServiceWorkerClientId>,
    ) {
        let document_url = self.document_url().clone();
        let storage_key = self.service_worker_document_storage_key();
        let retained_window = self.retained_service_worker_window(
            WindowDocumentOwner::Frame(transition.current_owner()),
            &storage_key,
        );
        let client_id = Self::register_main_service_worker_client(
            &self.browser_context_runtime,
            document_url,
            storage_key,
            transition.current_owner(),
            self.service_worker_task_sender(),
            reserved_client_id,
            retained_window,
        );
        let retired_client_id = std::mem::replace(&mut self.service_worker_client_id, client_id);
        if retired_client_id != client_id {
            self.browser_context_runtime
                .unregister_service_worker_client(retired_client_id);
        }
        self.service_worker_control = None;
        assert!(
            self.frame_owner_store
                .set_current_main_service_worker_client_id(Some(client_id)),
            "initial Document commit requires a current service worker client owner"
        );
    }

    pub(crate) fn service_worker_task_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageServiceWorkerTaskSender {
        self.service_worker_task_tx.clone()
    }

    fn ensure_service_worker_client_for_request_context(
        &mut self,
        request_context: &ServiceWorkerWindowRequestContext,
    ) -> ServiceWorkerClientId {
        let dispatch_scope = request_context.owner().dispatch_scope();
        let client_id = match dispatch_scope {
            OwnerDispatchScope::Top => self.service_worker_client_id,
            OwnerDispatchScope::Child(handle) => {
                if let Some(client_id) = self
                    .child_browsing_contexts
                    .get(&handle)
                    .and_then(|entry| entry.service_worker_client_id())
                {
                    client_id
                } else {
                    let client_id = self
                        .browser_context_runtime
                        .allocate_service_worker_client_id();
                    if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
                        entry.set_service_worker_client_id(client_id);
                    }
                    self.set_frame_owner_child_service_worker_client_id(handle, Some(client_id));
                    client_id
                }
            }
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                if let Some(client_id) = self.service_worker_popup_clients.get(&popup_id).copied() {
                    client_id
                } else {
                    let client_id = self
                        .browser_context_runtime
                        .allocate_service_worker_client_id();
                    self.service_worker_popup_clients
                        .insert(popup_id, client_id);
                    client_id
                }
            }
        };
        let frame_type = match dispatch_scope {
            OwnerDispatchScope::Child(_) => ServiceWorkerClientFrameType::Nested,
            OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => {
                ServiceWorkerClientFrameType::TopLevel
            }
        };
        let document_owner = Some(request_context.owner().window_document_owner());
        self.browser_context_runtime
            .register_allocated_service_worker_client(
                client_id,
                request_context.document_url().clone(),
                request_context.serialized_storage_key(),
                frame_type,
                document_owner,
                self.service_worker_task_sender(),
            );
        client_id
    }

    fn service_worker_window_owner_for_dispatch_scope(
        &self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<ServiceWorkerWindowOwner> {
        let document_owner = match dispatch_scope {
            OwnerDispatchScope::Top => {
                WindowDocumentOwner::Frame(self.current_main_document_task_owner()?)
            }
            OwnerDispatchScope::Child(handle) => WindowDocumentOwner::Frame(
                self.frame_owner_store
                    .current_child_document_task_owner(handle)?,
            ),
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                WindowDocumentOwner::LightweightPopup(
                    self.current_lightweight_popup_document_owner(popup_id)?,
                )
            }
        };
        Some(ServiceWorkerWindowOwner::new(
            dispatch_scope,
            document_owner,
        ))
    }

    #[cfg(test)]
    pub(crate) fn service_worker_window_client_target_for_test(
        &self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<crate::types::ServiceWorkerWindowClientTarget> {
        let owner = self.service_worker_window_owner_for_dispatch_scope(dispatch_scope)?;
        Some(crate::types::ServiceWorkerWindowClientTarget {
            client_id: self.service_worker_client_id_for_subresource_owner(dispatch_scope),
            document_owner: owner.window_document_owner(),
        })
    }

    pub(crate) fn service_worker_window_request_context(
        &mut self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<ServiceWorkerWindowRequestContext> {
        // close() marks the Window closed before its queued document cleanup.
        // New requests would lose their resolvers when that cleanup runs.
        if self.browsing_context_is_closed() {
            return None;
        }
        if let OwnerDispatchScope::LightweightPopup(popup_id) = dispatch_scope
            && !self.lightweight_popup_is_open(popup_id)
        {
            return None;
        }
        let owner = self.service_worker_window_owner_for_dispatch_scope(dispatch_scope)?;
        let (document_url, storage_key) = match dispatch_scope {
            OwnerDispatchScope::Top => (
                self.document_url().clone(),
                self.top_document_storage_context().storage_key().clone(),
            ),
            OwnerDispatchScope::Child(handle) => (
                self.child_browsing_context_current_url(handle)?,
                self.storage_context_for_child_browsing_context(handle)?
                    .storage_key()
                    .clone(),
            ),
            OwnerDispatchScope::LightweightPopup(popup_id) => (
                self.lightweight_popup_document_url(popup_id)?,
                self.storage_context_for_lightweight_popup(popup_id)?
                    .storage_key()
                    .clone(),
            ),
        };
        Some(ServiceWorkerWindowRequestContext {
            owner,
            document_url,
            storage_key,
        })
    }

    pub(crate) fn service_worker_window_owner_is_current(
        &self,
        owner: ServiceWorkerWindowOwner,
    ) -> bool {
        self.window_document_owner_is_current(owner.window_document_owner())
            && match (owner.dispatch_scope(), owner.window_document_owner()) {
                (OwnerDispatchScope::Top, WindowDocumentOwner::Frame(document_owner)) => {
                    self.current_main_document_task_owner() == Some(document_owner)
                }
                (OwnerDispatchScope::Child(handle), WindowDocumentOwner::Frame(document_owner)) => {
                    self.frame_owner_store
                        .current_child_document_task_owner(handle)
                        == Some(document_owner)
                }
                (
                    OwnerDispatchScope::LightweightPopup(popup_id),
                    WindowDocumentOwner::LightweightPopup(document_owner),
                ) => document_owner.popup_id() == popup_id,
                _ => false,
            }
    }

    pub(crate) fn window_document_owner_is_current(&self, owner: WindowDocumentOwner) -> bool {
        match owner {
            WindowDocumentOwner::Frame(owner) => {
                self.frame_owner_store.document_task_owner_is_current(owner)
            }
            WindowDocumentOwner::LightweightPopup(owner) => {
                self.lightweight_popup_document_owner_is_current(owner)
            }
        }
    }

    pub(crate) fn window_document_owner_is_current_for_dispatch_scope(
        &self,
        owner: WindowDocumentOwner,
        dispatch_scope: OwnerDispatchScope,
    ) -> bool {
        match (owner, dispatch_scope) {
            (WindowDocumentOwner::Frame(owner), OwnerDispatchScope::Top) => {
                self.current_main_document_task_owner() == Some(owner)
            }
            (WindowDocumentOwner::Frame(owner), OwnerDispatchScope::Child(handle)) => {
                self.current_child_document_task_owner(handle) == Some(owner)
            }
            (
                WindowDocumentOwner::LightweightPopup(owner),
                OwnerDispatchScope::LightweightPopup(popup_id),
            ) => {
                owner.popup_id() == popup_id
                    && self.current_lightweight_popup_document_owner(popup_id) == Some(owner)
            }
            _ => false,
        }
    }

    pub(crate) fn retire_service_worker_window_document_owner(
        &mut self,
        retired_owner: WindowDocumentOwner,
    ) {
        self.retire_service_worker_document_requests(retired_owner);
        self.service_worker_window_environments
            .remove(&retired_owner.window_identity());
    }

    fn retire_service_worker_document_requests(&mut self, retired_owner: WindowDocumentOwner) {
        self.retire_web_mcp_document(retired_owner);
        self.service_worker_client_message_queues.remove(&retired_owner);
        let registration_count = self.pending_service_worker_registrations.len();
        let unregister_count = self.pending_service_worker_unregisters.len();
        let ready_count = self.pending_service_worker_ready.len();
        self.pending_service_worker_registrations
            .retain(|pending| !pending.target().same_window(retired_owner));
        self.pending_service_worker_unregisters
            .retain(|pending| !pending.target().same_window(retired_owner));
        self.pending_service_worker_ready
            .retain(|pending| !pending.target().same_window(retired_owner));
        tracing::debug!(
            ?retired_owner,
            retired_registration_resolvers =
                registration_count - self.pending_service_worker_registrations.len(),
            retired_unregister_resolvers =
                unregister_count - self.pending_service_worker_unregisters.len(),
            retired_ready_resolvers = ready_count - self.pending_service_worker_ready.len(),
            "retired service worker Document requests"
        );
    }

    pub(crate) fn rebind_service_worker_containers_after_navigation(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        retired: FrameDocumentTaskOwner,
        current: FrameDocumentTaskOwner,
    ) {
        let retired = WindowDocumentOwner::Frame(retired);
        let current = WindowDocumentOwner::Frame(current);
        debug_assert!(retired.same_window(current));
        let containers = {
            let host = unsafe { &mut *host_ptr };
            host.retire_service_worker_document_requests(retired);
            let window = current.window_identity();
            let Some(environment) = host.service_worker_window_environments.get(&window) else {
                return;
            };
            let dispatch_scope = environment.dispatch_scope;
            let objects = environment.objects.clone();
            let containers = host.service_worker_containers_for_window(scope, window);
            let storage_key = host
                .service_worker_window_request_context(dispatch_scope)
                .map(|context| context.serialized_storage_key());
            if let Some(subscription) = storage_key
                .as_deref()
                .and_then(|key| host.retained_service_worker_window(current, key))
            {
                let controller = subscription.receiver.take_pending_controller();
                objects.set_controller(controller.as_ref());
            } else {
                host.service_worker_window_environments.remove(&window);
            }
            containers
        };
        for (realm, container) in containers {
            let dispatch_scope = realm.dispatch_scope();
            let host = unsafe { &mut *host_ptr };
            if !host.window_document_owner_is_current_for_dispatch_scope(current, dispatch_scope)
                || !host.window_execution_context_identity_is_current(realm)
            {
                continue;
            }
            if let Some(context) = container.get_creation_context(scope) {
                let scope = &mut v8::ContextScope::new(scope, context);
                crate::context_bootstrap::rebind_service_worker_container(scope, container);
            }
        }
    }

    pub(crate) fn rebind_service_worker_document_after_open(
        &self,
        dispatch_scope: OwnerDispatchScope,
        retired_owner: FrameDocumentTaskOwner,
        current_owner: FrameDocumentTaskOwner,
        document_url: Url,
    ) {
        let Some(client_id) = self.service_worker_client_id_for_window_owner(dispatch_scope) else {
            return;
        };
        let previous = WindowDocumentOwner::Frame(retired_owner);
        let current = WindowDocumentOwner::Frame(current_owner);
        // The live Window keeps its service worker client, subscriptions and
        // queued results. Only the address used for Document work changes.
        if !self
            .browser_context_runtime
            .rebind_service_worker_window_document(client_id, previous, current, document_url)
        {
            tracing::warn!(
                ?previous,
                ?current,
                "could not rebind the service worker Window client"
            );
        }
    }

    pub(crate) fn retire_service_worker_realm(&mut self, token: RuntimeObservableContextToken) {
        let is_retired = |promise: &ServiceWorkerPromiseResolver| {
            promise
                .realm
                .is_some_and(|realm| realm.realm_token() == token)
        };
        self.pending_service_worker_registrations
            .retain(|pending| !pending.payload().belongs_to_realm(token));
        self.pending_service_worker_unregisters
            .retain(|pending| !is_retired(pending.payload()));
        self.pending_service_worker_ready
            .retain(|pending| !pending.payload().registration.belongs_to_realm(token));
        for environment in self.service_worker_window_environments.values_mut() {
            environment
                .containers
                .retain(|observer| observer.realm.realm_token() != token);
        }
    }

    fn service_worker_promise_resolver(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        owner: ServiceWorkerWindowOwner,
    ) -> ServiceWorkerPromiseResolver {
        let context = scope.get_current_context();
        // A borrowed method can create its Promise in another Window's
        // concrete realm. A lightweight popup shares its opener's context.
        let realm = match owner.dispatch_scope() {
            dispatch_scope @ OwnerDispatchScope::LightweightPopup(_) => self
                .current_runtime_window_execution_context_identity_for_dispatch_scope(
                    scope,
                    dispatch_scope,
                ),
            _ => self.window_execution_context_identity_for_access_check(context),
        };
        ServiceWorkerPromiseResolver {
            owner,
            realm,
            context: v8::Global::new(scope, context),
            resolver: v8::Global::new(scope, resolver),
        }
    }

    fn service_worker_promise_is_current(&self, pending: &ServiceWorkerPromiseResolver) -> bool {
        pending
            .realm
            .is_some_and(|realm| self.service_worker_observation_is_current(pending.owner, realm))
    }

    fn service_worker_registration_resolver(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        owner: ServiceWorkerWindowOwner,
        container: v8::Local<'_, v8::Object>,
    ) -> ServiceWorkerRegistrationResolver {
        let promise = self.service_worker_promise_resolver(scope, resolver, owner);
        let container_realm = container.get_creation_context(scope).and_then(|context| {
            let scope = &mut v8::ContextScope::new(scope, context);
            self.current_runtime_window_execution_context_identity_for_dispatch_scope(
                scope,
                owner.dispatch_scope(),
            )
        });
        ServiceWorkerRegistrationResolver {
            promise,
            container: v8::Global::new(scope, container),
            container_realm,
        }
    }

    fn service_worker_registration_resolver_is_current(
        &self,
        pending: &ServiceWorkerRegistrationResolver,
    ) -> bool {
        self.service_worker_promise_is_current(&pending.promise)
            && pending
                .container_realm
                .is_some_and(|realm| self.window_execution_context_identity_is_current(realm))
    }

    fn service_worker_document_storage_key(&mut self) -> String {
        self.top_document_storage_context()
            .storage_key()
            .serialized_storage_key()
    }

    pub(crate) fn register_pending_service_worker_registration(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        owner: ServiceWorkerWindowOwner,
        container: v8::Local<'_, v8::Object>,
    ) -> (
        ServiceWorkerRegistrationRequestId,
        WindowDocumentOwner,
        crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) {
        let registration =
            self.service_worker_registration_resolver(scope, resolver, owner, container);
        let request_id = self.pending_service_worker_registrations.insert(
            owner.window_document_owner(),
            (),
            registration,
        );
        tracing::debug!(
            ?request_id,
            dispatch_scope = ?owner.dispatch_scope(),
            window_document_owner = ?owner.window_document_owner(),
            "registered owner-bound service worker registration resolver"
        );
        (
            request_id,
            owner.window_document_owner(),
            self.service_worker_task_sender(),
        )
    }

    pub(crate) fn take_pending_service_worker_registration(
        &mut self,
        request_id: ServiceWorkerRegistrationRequestId,
        document_owner: WindowDocumentOwner,
    ) -> Option<ServiceWorkerRegistrationResolver> {
        self.pending_service_worker_registrations
            .remove_exact(request_id, document_owner, ())
            .map(PendingEntry::into_payload)
            .filter(|pending| self.service_worker_registration_resolver_is_current(pending))
    }

    #[cfg(test)]
    pub(crate) fn pending_service_worker_registration_owners_for_test(
        &self,
    ) -> Vec<(ServiceWorkerRegistrationRequestId, ServiceWorkerWindowOwner)> {
        let mut owners = self
            .pending_service_worker_registrations
            .entries()
            .map(|(request_id, pending)| (request_id, pending.payload().promise.owner))
            .collect::<Vec<_>>();
        owners.sort_by_key(|(request_id, _)| *request_id);
        owners
    }

    pub(crate) fn register_pending_service_worker_unregister(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        owner: ServiceWorkerWindowOwner,
    ) -> (
        ServiceWorkerUnregisterRequestId,
        WindowDocumentOwner,
        crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) {
        let promise = self.service_worker_promise_resolver(scope, resolver, owner);
        let request_id = self.pending_service_worker_unregisters.insert(
            owner.window_document_owner(),
            (),
            promise,
        );
        tracing::debug!(
            ?request_id,
            dispatch_scope = ?owner.dispatch_scope(),
            window_document_owner = ?owner.window_document_owner(),
            "registered owner-bound service worker unregister resolver"
        );
        (
            request_id,
            owner.window_document_owner(),
            self.service_worker_task_sender(),
        )
    }

    pub(crate) fn take_pending_service_worker_unregister(
        &mut self,
        request_id: ServiceWorkerUnregisterRequestId,
        document_owner: WindowDocumentOwner,
    ) -> Option<ServiceWorkerPromiseResolver> {
        self.pending_service_worker_unregisters
            .remove_exact(request_id, document_owner, ())
            .map(PendingEntry::into_payload)
            .filter(|pending| self.service_worker_promise_is_current(pending))
    }

    pub(crate) fn install_pending_service_worker_ready(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        request_context: ServiceWorkerWindowRequestContext,
        container: v8::Local<'_, v8::Object>,
    ) {
        let owner = request_context.owner();
        let registration =
            self.service_worker_registration_resolver(scope, resolver, owner, container);
        let request_id = self.pending_service_worker_ready.insert(
            owner.window_document_owner(),
            (),
            PendingServiceWorkerReady {
                request_context,
                registration,
                attached: false,
            },
        );
        tracing::debug!(
            ?request_id,
            dispatch_scope = ?owner.dispatch_scope(),
            window_document_owner = ?owner.window_document_owner(),
            "registered owner-bound service worker ready resolver"
        );
    }

    fn pending_service_worker_ready_requests(
        &self,
    ) -> Vec<(
        ServiceWorkerReadyRequestId,
        ServiceWorkerWindowRequestContext,
        crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    )> {
        self.pending_service_worker_ready
            .entries()
            .filter(|(_, pending)| !pending.payload().attached)
            .map(|(request_id, pending)| {
                (
                    request_id,
                    pending.payload().request_context.clone(),
                    self.service_worker_task_sender(),
                )
            })
            .collect()
    }

    pub(crate) fn take_pending_service_worker_ready(
        &mut self,
        request_id: ServiceWorkerReadyRequestId,
        document_owner: WindowDocumentOwner,
    ) -> Option<ServiceWorkerRegistrationResolver> {
        self.pending_service_worker_ready
            .remove_exact(request_id, document_owner, ())
            .map(|entry| entry.into_payload().registration)
            .filter(|pending| self.service_worker_registration_resolver_is_current(pending))
    }

    #[cfg(test)]
    pub(crate) fn pending_service_worker_ready_owners_for_test(
        &self,
    ) -> Vec<(ServiceWorkerReadyRequestId, ServiceWorkerWindowOwner)> {
        let mut owners = self
            .pending_service_worker_ready
            .entries()
            .map(|(request_id, pending)| (request_id, pending.payload().request_context.owner()))
            .collect::<Vec<_>>();
        owners.sort_by_key(|(request_id, _)| *request_id);
        owners
    }

    #[cfg(test)]
    pub(crate) fn service_worker_container_observers_for_test(
        &self,
    ) -> Vec<(ServiceWorkerWindowOwner, String)> {
        self.service_worker_window_environments
            .values()
            .flat_map(|environment| {
                environment.containers.iter().filter_map(|observer| {
                    let owner = self.service_worker_window_owner_for_dispatch_scope(
                        observer.realm.dispatch_scope(),
                    )?;
                    Some((owner, environment.objects.storage_key().unwrap().to_owned()))
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn service_worker_subscription_for_test(
        &self,
        owner: WindowDocumentOwner,
    ) -> Option<std::sync::Weak<ServiceWorkerWindowReceiver>> {
        self.service_worker_window_environments
            .get(&owner.window_identity())
            .map(|environment| Arc::downgrade(&environment.subscription.receiver))
    }

    pub(crate) fn start_service_worker_runtime(
        &mut self,
        script_url: Url,
        scope_url: Url,
        script_kind: WorkerScriptKind,
        update_via_cache: ServiceWorkerUpdateViaCache,
        request_context: &ServiceWorkerWindowRequestContext,
        request_client: crate::network::ResourceRequestClient,
        register_request_id: ServiceWorkerRegistrationRequestId,
        register_document_owner: WindowDocumentOwner,
        register_completion_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) {
        let client_id = self.ensure_service_worker_client_for_request_context(request_context);
        let creator_secure_context =
            moli_url::is_potentially_trustworthy_url(request_context.document_url());
        let secure_context =
            WorkerSecureContextPolicy::Inherited(creator_secure_context).resolve(&script_url);
        let network_policy = WorkerNetworkPolicy {
            secure_context: WorkerSecureContextPolicy::Inherited(secure_context),
            permission_overrides: self.permission_overrides().to_vec(),
            extra_http_headers: self.extra_http_headers().clone(),
            network_offline: self.network_offline(),
            blocked_url_patterns: self.blocked_url_patterns().to_vec(),
            network_partition_key: None,
        };
        let document_url = request_context.document_url().clone();
        let storage_key = request_context.serialized_storage_key();
        let storage_key_top_level_site = Some(request_context.storage_key_top_level_site());
        self.browser_context_runtime
            .service_worker_runtime()
            .start_registration_with_storage_key(
                script_url,
                scope_url,
                document_url,
                storage_key,
                script_kind,
                request_client,
                network_policy,
                self.browser_context_runtime(),
                storage_key_top_level_site,
                self.indexed_db_manager(),
                Some(self.storage_bucket_store()),
                update_via_cache,
                Some(client_id),
                register_request_id,
                register_document_owner,
                register_completion_tx,
            );
        self.watch_pending_service_worker_ready();
    }

    pub(crate) fn update_service_worker_registration(
        &mut self,
        registration_id: ServiceWorkerRegistrationId,
        scope_url: Url,
        registration_storage_key: &str,
        request_context: &ServiceWorkerWindowRequestContext,
        request_client: crate::network::ResourceRequestClient,
        register_request_id: ServiceWorkerRegistrationRequestId,
        register_document_owner: WindowDocumentOwner,
        register_completion_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) {
        let client_id = self.ensure_service_worker_client_for_request_context(request_context);
        let creator_secure_context =
            moli_url::is_potentially_trustworthy_url(request_context.document_url());
        let secure_context =
            WorkerSecureContextPolicy::Inherited(creator_secure_context).resolve(&scope_url);
        let network_policy = WorkerNetworkPolicy {
            secure_context: WorkerSecureContextPolicy::Inherited(secure_context),
            permission_overrides: self.permission_overrides().to_vec(),
            extra_http_headers: self.extra_http_headers().clone(),
            network_offline: self.network_offline(),
            blocked_url_patterns: self.blocked_url_patterns().to_vec(),
            network_partition_key: None,
        };
        let document_url = request_context.document_url().clone();
        let storage_key_top_level_site =
            moli_storage_key::deserialize_serialized_storage_key(registration_storage_key)
                .map(|storage_key| storage_key.top_level_site().to_owned());
        self.browser_context_runtime
            .service_worker_runtime()
            .start_update_registration_with_storage_key(
                registration_id,
                scope_url,
                document_url,
                registration_storage_key.to_owned(),
                request_client,
                network_policy,
                self.browser_context_runtime(),
                storage_key_top_level_site,
                self.indexed_db_manager(),
                Some(self.storage_bucket_store()),
                Some(client_id),
                register_request_id,
                register_document_owner,
                register_completion_tx,
            );
        self.watch_pending_service_worker_ready();
    }

    pub(crate) fn watch_pending_service_worker_ready(&mut self) -> bool {
        let requests = self.pending_service_worker_ready_requests();
        let mut attached_any = false;
        for (request_id, request_context, completion_tx) in requests {
            let client_id = self.ensure_service_worker_client_for_request_context(&request_context);
            if self
                .browser_context_runtime
                .watch_service_worker_ready_registration(
                    request_context.document_url().clone(),
                    request_context.serialized_storage_key(),
                    client_id,
                    request_id,
                    request_context.owner().window_document_owner(),
                    completion_tx,
                )
            {
                if let Some(pending) = self.pending_service_worker_ready.payload_mut(request_id) {
                    pending.attached = true;
                }
                attached_any = true;
            }
        }
        attached_any
    }

    pub(crate) fn show_service_worker_notification(
        &self,
        scope_url: &Url,
        title: String,
        tag: String,
        metadata: crate::runtime::ServiceWorkerNotificationMetadata,
        actions: Vec<ServiceWorkerNotificationAction>,
        data: V8StructuredClonePayload,
    ) -> bool {
        self.browser_context_runtime
            .show_service_worker_notification(scope_url, title, tag, metadata, actions, data)
    }

    pub(crate) fn service_worker_notifications(
        &self,
        scope_url: &Url,
        tag: Option<&str>,
    ) -> Vec<crate::runtime::ServiceWorkerNotificationSnapshot> {
        self.browser_context_runtime
            .service_worker_notifications(scope_url, tag)
    }

    pub(crate) fn register_service_worker_sync(&self, scope_url: &Url, tag: String) -> bool {
        self.browser_context_runtime
            .register_service_worker_sync(scope_url, tag)
    }

    pub(crate) fn service_worker_sync_tags(&self, scope_url: &Url) -> Vec<String> {
        self.browser_context_runtime
            .service_worker_sync_tags(scope_url)
    }

    pub(crate) fn register_service_worker_periodic_sync(
        &self,
        scope_url: &Url,
        tag: String,
        min_interval_ms: u64,
    ) -> bool {
        self.browser_context_runtime
            .register_service_worker_periodic_sync(scope_url, tag, min_interval_ms)
    }

    pub(crate) fn service_worker_periodic_sync_tags(&self, scope_url: &Url) -> Vec<String> {
        self.browser_context_runtime
            .service_worker_periodic_sync_tags(scope_url)
    }

    pub(crate) fn unregister_service_worker_periodic_sync(
        &self,
        scope_url: &Url,
        tag: &str,
    ) -> bool {
        self.browser_context_runtime
            .unregister_service_worker_periodic_sync(scope_url, tag)
    }

    pub(crate) fn service_worker_navigation_preload_state(
        &self,
        scope_url: &Url,
    ) -> Option<ServiceWorkerNavigationPreloadState> {
        self.browser_context_runtime
            .service_worker_navigation_preload_state(scope_url)
    }

    pub(crate) fn set_service_worker_navigation_preload_enabled(
        &self,
        scope_url: &Url,
        enabled: bool,
    ) -> Result<(), ServiceWorkerNavigationPreloadStateError> {
        self.browser_context_runtime
            .set_service_worker_navigation_preload_enabled(scope_url, enabled)
    }

    pub(crate) fn set_service_worker_navigation_preload_header_value(
        &self,
        scope_url: &Url,
        header_value: String,
    ) -> Result<(), ServiceWorkerNavigationPreloadStateError> {
        self.browser_context_runtime
            .set_service_worker_navigation_preload_header_value(scope_url, header_value)
    }

    pub(crate) fn subscribe_service_worker_push(
        &self,
        scope_url: &Url,
        user_visible_only: bool,
    ) -> Option<ServiceWorkerPushSubscriptionSnapshot> {
        self.browser_context_runtime
            .subscribe_service_worker_push(scope_url, user_visible_only)
    }

    pub(crate) fn service_worker_push_subscription(
        &self,
        scope_url: &Url,
    ) -> Option<ServiceWorkerPushSubscriptionSnapshot> {
        self.browser_context_runtime
            .service_worker_push_subscription(scope_url)
    }

    pub(crate) fn unsubscribe_service_worker_push(&self, scope_url: &Url) -> bool {
        self.browser_context_runtime
            .unsubscribe_service_worker_push(scope_url)
    }

    pub(crate) fn close_service_worker_notification(
        &self,
        registration_id: crate::runtime::ServiceWorkerRegistrationId,
        notification_id: u64,
    ) -> bool {
        self.browser_context_runtime
            .close_service_worker_notification(registration_id, notification_id)
    }

    pub(crate) fn track_service_worker_container(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        container: v8::Local<'_, v8::Object>,
        context: &ServiceWorkerWindowRequestContext,
    ) -> Option<Rc<ServiceWorkerWindowObjects>> {
        let owner = context.owner();
        let realm = self.current_runtime_window_execution_context_identity_for_dispatch_scope(
            scope,
            owner.dispatch_scope(),
        )?;
        let window = owner.window_document_owner().window_identity();
        let storage_key = context.serialized_storage_key();
        if self
            .retained_service_worker_window(owner.window_document_owner(), &storage_key)
            .is_none()
        {
            let client_id = self.ensure_service_worker_client_for_request_context(context);
            let subscription = self
                .browser_context_runtime
                .service_worker_runtime()
                .window_subscription(client_id, owner.window_document_owner())?;
            let objects = Rc::new(ServiceWorkerWindowObjects::for_storage_key(storage_key));
            if objects.storage_key() == Some(subscription.receiver.storage_key.as_str()) {
                let controller = subscription.receiver.take_pending_controller();
                objects.set_controller(controller.as_ref());
            }
            self.service_worker_window_environments.insert(
                window,
                ServiceWorkerWindowEnvironment {
                    dispatch_scope: owner.dispatch_scope(),
                    subscription,
                    objects,
                    containers: Vec::new(),
                },
            );
        }
        let environment = self
            .service_worker_window_environments
            .get_mut(&window)
            .unwrap();
        environment
            .containers
            .retain(|observer| !observer.container.is_empty());
        if !environment.containers.iter().any(|observer| {
            observer.realm == realm && observer.container.to_local(scope) == Some(container)
        }) {
            environment.containers.push(ServiceWorkerContainerObserver {
                realm,
                container: v8::Weak::new(scope, container),
            });
        }
        Some(environment.objects.clone())
    }

    fn retained_service_worker_window(
        &self,
        owner: WindowDocumentOwner,
        storage_key: &str,
    ) -> Option<Arc<ServiceWorkerWindowSubscription>> {
        let environment = self
            .service_worker_window_environments
            .get(&owner.window_identity())?;
        (environment.objects.storage_key() == Some(storage_key)
            && environment.subscription.receiver.storage_key == storage_key)
            .then(|| environment.subscription.clone())
    }

    pub(crate) fn service_worker_objects_for_subscription(
        &self,
        window: &Arc<ServiceWorkerWindowReceiver>,
        registration_id: ServiceWorkerRegistrationId,
        storage_key: &str,
    ) -> Option<Rc<ServiceWorkerWindowObjects>> {
        let environment = self
            .service_worker_window_environments
            .get(&window.window)?;
        (Arc::ptr_eq(&environment.subscription.receiver, window)
            && environment
                .objects
                .accepts_registration_change(registration_id, storage_key))
        .then(|| environment.objects.clone())
    }

    pub(crate) fn service_worker_objects_for_window(
        &self,
        window: WindowIdentity,
    ) -> Option<Rc<ServiceWorkerWindowObjects>> {
        self.service_worker_window_environments
            .get(&window)
            .map(|environment| environment.objects.clone())
    }

    pub(crate) fn service_worker_observation_is_current(
        &self,
        owner: ServiceWorkerWindowOwner,
        realm: WindowExecutionContextIdentity,
    ) -> bool {
        !self.browsing_context_is_closed()
            && self.window_execution_context_identity_is_current(realm)
            && self
                .service_worker_window_owner_for_dispatch_scope(owner.dispatch_scope())
                .is_some_and(|current| {
                    self.same_service_worker_document(
                        current.window_document_owner(),
                        owner.window_document_owner(),
                    )
                })
    }

    pub(crate) fn service_worker_containers_for_window<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        window: WindowIdentity,
    ) -> Vec<(WindowExecutionContextIdentity, v8::Local<'s, v8::Object>)> {
        let Some(environment) = self.service_worker_window_environments.get(&window) else {
            return Vec::new();
        };
        environment
            .containers
            .iter()
            .filter_map(|observer| {
                observer
                    .container
                    .to_local(scope)
                    .map(|container| (observer.realm, container))
            })
            .collect()
    }

    pub(crate) fn clear_service_worker_controllers_for_window(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        retired_owner: WindowDocumentOwner,
    ) {
        if let Some(objects) =
            self.service_worker_objects_for_window(retired_owner.window_identity())
        {
            objects.set_controller(None);
        }
        for (_, container) in
            self.service_worker_containers_for_window(scope, retired_owner.window_identity())
        {
            if let Some(context) = container.get_creation_context(scope) {
                let scope = &mut v8::ContextScope::new(scope, context);
                crate::context_bootstrap::retire_service_worker_container(scope, container);
            }
        }
    }

    pub(crate) fn unregister_service_worker_control(
        &mut self,
        request_context: &ServiceWorkerWindowRequestContext,
        request_id: ServiceWorkerUnregisterRequestId,
        document_owner: WindowDocumentOwner,
        completion_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) -> ServiceWorkerUnregisterStart {
        let state = self.service_worker_control_state_for_window_owner(
            request_context.owner().dispatch_scope(),
        );
        if let Some(state) = state.as_ref() {
            return self.unregister_service_worker_scope(
                state.scope_url(),
                request_context.serialized_storage_key(),
                request_id,
                document_owner,
                completion_tx,
            );
        }
        ServiceWorkerUnregisterStart::Completed(false)
    }

    pub(crate) fn unregister_service_worker_scope(
        &mut self,
        scope_url: &Url,
        storage_key: String,
        request_id: ServiceWorkerUnregisterRequestId,
        document_owner: WindowDocumentOwner,
        completion_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) -> ServiceWorkerUnregisterStart {
        self.browser_context_runtime
            .unregister_service_worker_scope(
                scope_url,
                storage_key,
                request_id,
                document_owner,
                completion_tx,
            )
    }

    fn service_worker_client_id_for_window_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<ServiceWorkerClientId> {
        match owner {
            OwnerDispatchScope::Top => Some(self.service_worker_client_id),
            OwnerDispatchScope::Child(handle) => self
                .child_browsing_contexts
                .get(&handle)
                .and_then(|entry| entry.service_worker_client_id()),
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.service_worker_popup_clients.get(&popup_id).copied()
            }
        }
    }

    fn service_worker_control_state_for_window_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<ServiceWorkerControlState> {
        self.browser_context_runtime
            .service_worker_controller_for_client(
                self.service_worker_client_id_for_window_owner(owner)?,
            )
            .or_else(|| {
                (owner == OwnerDispatchScope::Top)
                    .then(|| self.service_worker_control.clone())
                    .flatten()
            })
    }

    pub(crate) fn apply_service_worker_window_controller_change(
        &self,
        completion: ServiceWorkerControllerChangeCompletion,
    ) -> Option<ServiceWorkerWindowOwner> {
        let target = completion.target;
        let dispatch_scope = self.service_worker_window_client_owner(target.client_id)?;
        let owner = self.service_worker_window_owner_for_dispatch_scope(dispatch_scope)?;
        let document_owner = owner.window_document_owner();
        if !self.same_service_worker_document(target.document_owner, document_owner) {
            return None;
        }
        if let Some(subscription) = self
            .browser_context_runtime
            .service_worker_runtime_if_initialized()
            .and_then(|runtime| runtime.window_subscription(target.client_id, document_owner))
        {
            let receiver = &subscription.receiver;
            let environment = self
                .service_worker_window_environments
                .get(&receiver.window);
            if let Some(environment) = environment.filter(|environment| {
                Arc::ptr_eq(&environment.subscription, &subscription)
                    && environment.objects.storage_key() == Some(receiver.storage_key.as_str())
            }) {
                environment
                    .objects
                    .set_controller(completion.controller.as_ref());
            } else {
                receiver.set_pending_controller(completion.controller);
            }
        }
        Some(owner)
    }

    pub(crate) fn same_service_worker_document(
        &self,
        previous: WindowDocumentOwner,
        current: WindowDocumentOwner,
    ) -> bool {
        if previous == current {
            return true;
        }
        let (Some(previous_document), Some(current_document)) = (
            previous.frame_document_owner(),
            current.frame_document_owner(),
        ) else {
            return false;
        };
        let documents = &self.frame_owner_store.documents;
        // A navigation can reuse the Window. A new task owner for the same
        // DOM Document represents document.open() and keeps its publications.
        previous.same_window(current)
            && documents
                .get(&previous_document.document_id)
                .zip(documents.get(&current_document.document_id))
                .is_some_and(|(previous, current)| {
                    previous.document_handle == current.document_handle
                })
    }

    pub(crate) fn service_worker_client_id(&self) -> ServiceWorkerClientId {
        self.service_worker_client_id
    }

    fn service_worker_child_client_handle(
        &self,
        client_id: ServiceWorkerClientId,
    ) -> Option<crate::document_runtime::DomHandle> {
        self.child_browsing_contexts
            .iter()
            .find_map(|(handle, entry)| {
                entry
                    .has_service_worker_client_id(client_id)
                    .then_some(*handle)
            })
    }

    fn service_worker_window_client_owner(
        &self,
        client_id: ServiceWorkerClientId,
    ) -> Option<OwnerDispatchScope> {
        if client_id == self.service_worker_client_id {
            return Some(OwnerDispatchScope::Top);
        }
        if let Some(handle) = self.service_worker_child_client_handle(client_id) {
            return Some(OwnerDispatchScope::Child(handle));
        }
        self.service_worker_popup_clients
            .iter()
            .find_map(|(popup_id, popup_client_id)| {
                (*popup_client_id == client_id)
                    .then_some(OwnerDispatchScope::LightweightPopup(*popup_id))
            })
    }

    pub(crate) fn service_worker_window_client_completion_owner(
        &self,
        target: crate::types::ServiceWorkerWindowClientTarget,
    ) -> Option<ServiceWorkerWindowOwner> {
        let Some(dispatch_scope) = self.service_worker_window_client_owner(target.client_id) else {
            tracing::debug!(
                client_id = ?target.client_id,
                target_document_owner = ?target.document_owner,
                "dropped service worker completion for retired window client"
            );
            return None;
        };
        let Some(owner) = self.service_worker_window_owner_for_dispatch_scope(dispatch_scope)
        else {
            tracing::debug!(
                client_id = ?target.client_id,
                ?dispatch_scope,
                target_document_owner = ?target.document_owner,
                "dropped service worker completion for retired window document owner"
            );
            return None;
        };
        if owner.window_document_owner() != target.document_owner {
            tracing::debug!(
                client_id = ?target.client_id,
                ?dispatch_scope,
                window_document_owner = ?owner.window_document_owner(),
                target_document_owner = ?target.document_owner,
                "dropped stale service worker window client completion target"
            );
            return None;
        }
        Some(owner)
    }

    pub(crate) fn register_reserved_service_worker_top_level_client_for_navigation(
        &mut self,
        document_url: &Url,
    ) -> Option<ServiceWorkerClientId> {
        if !matches!(document_url.scheme(), "http" | "https")
            || !self
                .browser_context_runtime
                .ensure_service_worker_runtime_for_navigation()
        {
            return None;
        }
        let storage_key = service_worker_first_party_storage_key(document_url);
        Some(
            self.browser_context_runtime
                .register_reserved_service_worker_client(
                    document_url.clone(),
                    storage_key,
                    ServiceWorkerClientFrameType::TopLevel,
                    None,
                ),
        )
    }

    pub(crate) fn record_pending_service_worker_child_client_navigation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: crate::document_runtime::DomHandle,
        url: Url,
        continuation: crate::types::ServiceWorkerClientNavigateContinuation,
    ) -> Result<(), crate::service_worker_runtime::ServiceWorkerClientNavigateError> {
        if !self.child_browsing_contexts.contains_key(&handle) {
            return Err(
                crate::service_worker_runtime::ServiceWorkerClientNavigateError::type_error(
                    "The client was not found.",
                ),
            );
        }
        if self.child_browsing_context_has_pending_navigation_or_document_load(handle) {
            return Err(
                crate::service_worker_runtime::ServiceWorkerClientNavigateError::type_error(
                    "The client is already navigating.",
                ),
            );
        }

        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        if !self.navigate_child_browsing_context_to_url(scope, handle, url.as_str()) {
            return Err(
                crate::service_worker_runtime::ServiceWorkerClientNavigateError::type_error(
                    "Cannot navigate to URL.",
                ),
            );
        }
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.set_pending_service_worker_client_navigation(continuation);
        }
        Ok(())
    }

    pub(crate) fn register_or_update_service_worker_popup_client(
        &mut self,
        document_owner: crate::native_bridge::LightweightPopupDocumentOwner,
        document_url: Url,
        reserved_client: Option<RendererReservedServiceWorkerClient>,
    ) -> Option<ServiceWorkerClientId> {
        if !self.lightweight_popup_document_owner_is_current(document_owner) {
            tracing::debug!(
                ?document_owner,
                %document_url,
                "ignored service worker client projection for stale popup document"
            );
            return None;
        }
        let popup_id = document_owner.popup_id();
        let storage_key = self
            .storage_context_for_lightweight_popup(popup_id)?
            .storage_key()
            .serialized_storage_key();
        let owner = Some(WindowDocumentOwner::LightweightPopup(document_owner));
        if let Some(client_id) = reserved_client.map(RendererReservedServiceWorkerClient::release)
            && self
                .browser_context_runtime
                .update_service_worker_client_document_and_page_endpoint(
                    client_id,
                    document_url.clone(),
                    storage_key.clone(),
                    ServiceWorkerClientFrameType::TopLevel,
                    owner,
                    self.service_worker_task_sender(),
                    None,
                )
        {
            if let Some(previous_id) = self
                .service_worker_popup_clients
                .insert(popup_id, client_id)
                && previous_id != client_id
            {
                self.browser_context_runtime
                    .unregister_service_worker_client(previous_id);
            }
            return Some(client_id);
        }
        if let Some(client_id) = self.service_worker_popup_clients.get(&popup_id).copied() {
            self.browser_context_runtime
                .update_service_worker_client_document(
                    client_id,
                    document_url,
                    storage_key,
                    ServiceWorkerClientFrameType::TopLevel,
                    owner,
                );
            return Some(client_id);
        }
        let client_id = self.browser_context_runtime.register_service_worker_client(
            document_url.into(),
            storage_key,
            ServiceWorkerClientFrameType::TopLevel,
            owner,
            self.service_worker_task_sender(),
            None,
        );
        self.service_worker_popup_clients
            .insert(popup_id, client_id);
        Some(client_id)
    }

    pub(crate) fn update_service_worker_popup_client_if_registered(
        &mut self,
        popup_id: u64,
        document_url: Url,
    ) -> bool {
        let Some(client_id) = self.service_worker_popup_clients.get(&popup_id).copied() else {
            return false;
        };
        let Some(document_owner) = self.current_lightweight_popup_document_owner(popup_id) else {
            return false;
        };
        let Some(context) = self.storage_context_for_lightweight_popup(popup_id) else {
            return false;
        };
        let storage_key = context.storage_key().serialized_storage_key();
        self.browser_context_runtime
            .update_service_worker_client_document(
                client_id,
                document_url,
                storage_key,
                ServiceWorkerClientFrameType::TopLevel,
                Some(WindowDocumentOwner::LightweightPopup(document_owner)),
            )
    }

    pub(crate) fn register_or_update_service_worker_child_client(
        &mut self,
        handle: crate::document_runtime::DomHandle,
    ) -> Option<ServiceWorkerClientId> {
        if self
            .frame_owner_store
            .current_child_document_creation_kind(handle)
            == Some(crate::frame_owner_model::DocumentCreationKind::Error)
        {
            self.unregister_service_worker_child_client(handle);
            return None;
        }
        let document_url = self.child_browsing_context_current_url(handle)?;
        let storage_context = self.storage_context_for_child_browsing_context(handle)?;
        let storage_key = storage_context.storage_key().serialized_storage_key();
        let controller_source = if (moli_url::is_about_srcdoc(&document_url)
            || document_url.scheme() == "blob")
            && storage_context.origin() != "null"
            && self.child_browsing_context_secure_context_available(handle)
        {
            self.owner_dispatch_scope_for_node(handle)
                .and_then(|owner| self.service_worker_client_id_for_window_owner(owner))
        } else {
            None
        };
        let document = ServiceWorkerWindowClientDocument {
            url: document_url,
            controller_source,
            navigation_destination: self.navigation_destination_for_child_context(handle),
        };
        let document_owner = self
            .frame_owner_store
            .current_child_document_task_owner(handle)
            .map(WindowDocumentOwner::Frame)?;
        let retained_window = self.retained_service_worker_window(document_owner, &storage_key);
        let existing_client_id = self
            .child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.service_worker_client_id());
        if let Some(client_id) = existing_client_id
            && self
                .browser_context_runtime
                .update_service_worker_client_document_and_page_endpoint(
                    client_id,
                    document.clone(),
                    storage_key.clone(),
                    ServiceWorkerClientFrameType::Nested,
                    Some(document_owner),
                    self.service_worker_task_sender(),
                    retained_window.clone(),
                )
        {
            self.set_frame_owner_child_service_worker_client_id(handle, Some(client_id));
            return Some(client_id);
        }

        let client_id = self.browser_context_runtime.register_service_worker_client(
            document,
            storage_key,
            ServiceWorkerClientFrameType::Nested,
            Some(document_owner),
            self.service_worker_task_sender(),
            retained_window,
        );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.set_service_worker_client_id(client_id);
            self.set_frame_owner_child_service_worker_client_id(handle, Some(client_id));
        }
        Some(client_id)
    }

    pub(crate) fn register_reserved_service_worker_child_client_for_navigation(
        &mut self,
        handle: crate::document_runtime::DomHandle,
        document_url: &Url,
        storage_key: String,
        destination: moli_fetch::NavigationRequestDestination,
    ) {
        if !matches!(document_url.scheme(), "http" | "https") {
            self.clear_pending_service_worker_child_client(handle);
            return;
        }
        if !self
            .browser_context_runtime
            .ensure_service_worker_runtime_for_navigation()
        {
            self.clear_pending_service_worker_child_client(handle);
            return;
        }
        if !self.child_browsing_contexts.contains_key(&handle) {
            return;
        }
        self.clear_pending_service_worker_child_client(handle);
        let client_id = self
            .browser_context_runtime
            .register_reserved_service_worker_client(
                ServiceWorkerWindowClientDocument {
                    url: document_url.clone(),
                    controller_source: None,
                    navigation_destination: destination,
                },
                storage_key,
                ServiceWorkerClientFrameType::Nested,
                None,
            );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.set_pending_service_worker_client_id(client_id);
        } else {
            self.browser_context_runtime
                .unregister_service_worker_client(client_id);
        }
    }

    pub(crate) fn promote_pending_service_worker_child_client(
        &mut self,
        handle: crate::document_runtime::DomHandle,
    ) {
        if self
            .frame_owner_store
            .current_child_document_creation_kind(handle)
            == Some(crate::frame_owner_model::DocumentCreationKind::Error)
        {
            self.unregister_service_worker_child_client(handle);
            return;
        }
        let old_client_id = {
            let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
                return;
            };
            entry.promote_pending_service_worker_client_id()
        };
        if let Some(old_client_id) = old_client_id {
            self.browser_context_runtime
                .unregister_service_worker_client(old_client_id);
        }
        let current_client_id = self
            .child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.service_worker_client_id());
        self.set_frame_owner_child_service_worker_client_id(handle, current_client_id);
    }

    pub(crate) fn clear_pending_service_worker_child_client(
        &mut self,
        handle: crate::document_runtime::DomHandle,
    ) {
        let Some(client_id) = self
            .child_browsing_contexts
            .get_mut(&handle)
            .and_then(|entry| entry.take_pending_service_worker_client_id())
        else {
            return;
        };
        self.browser_context_runtime
            .unregister_service_worker_client(client_id);
    }

    pub(crate) fn clear_pending_service_worker_child_client_if_matches(
        &mut self,
        handle: crate::document_runtime::DomHandle,
        expected_client_id: Option<ServiceWorkerClientId>,
    ) {
        let Some(expected_client_id) = expected_client_id else {
            return;
        };
        let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
            self.browser_context_runtime
                .unregister_service_worker_client(expected_client_id);
            return;
        };
        if entry.pending_service_worker_client_id() != Some(expected_client_id) {
            return;
        }
        let removed_client_id = entry
            .take_pending_service_worker_client_id()
            .expect("matching reserved child client must remain pending");
        self.browser_context_runtime
            .unregister_service_worker_client(removed_client_id);
    }

    fn set_frame_owner_child_service_worker_client_id(
        &mut self,
        handle: crate::document_runtime::DomHandle,
        client_id: Option<ServiceWorkerClientId>,
    ) {
        let _ = self
            .frame_owner_store
            .set_current_child_service_worker_client_id(handle, client_id);
    }

    pub(crate) fn unregister_service_worker_child_client(
        &mut self,
        handle: crate::document_runtime::DomHandle,
    ) {
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The client was not found.".to_owned(),
        );
        self.clear_pending_service_worker_child_client(handle);
        let Some(client_id) = self
            .child_browsing_contexts
            .get_mut(&handle)
            .and_then(|entry| entry.take_service_worker_client_id())
        else {
            return;
        };
        self.set_frame_owner_child_service_worker_client_id(handle, None);
        self.browser_context_runtime
            .unregister_service_worker_client(client_id);
    }

    pub(crate) fn unregister_all_service_worker_child_clients(&mut self) {
        let handles = self
            .child_browsing_contexts
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for handle in handles {
            self.unregister_service_worker_child_client(handle);
        }
    }

    pub(crate) fn complete_pending_service_worker_child_client_navigation(
        &mut self,
        handle: crate::document_runtime::DomHandle,
    ) {
        let Some((client_id, continuation)) = self
            .child_browsing_contexts
            .get_mut(&handle)
            .and_then(|entry| {
                entry.take_pending_service_worker_client_navigation_for_current_client()
            })
        else {
            return;
        };
        let result = self.child_browsing_context_ancestor_origins(handle).map_or(
            Ok(None),
            |ancestor_origins| {
                self.browser_context_runtime
                    .service_worker_runtime()
                    .client_navigate_result_for_current_window_client(
                        continuation.source_version_id,
                        client_id,
                        ancestor_origins,
                    )
            },
        );
        self.browser_context_runtime
            .service_worker_runtime()
            .enqueue_client_navigate_completed(
                crate::types::ServiceWorkerClientNavigateCompletion {
                    request_id: continuation.request_id,
                    source_version_id: continuation.source_version_id,
                    source_run: continuation.source_run,
                    result,
                },
            );
    }

    pub(crate) fn reject_replaced_service_worker_child_client_navigation(
        &mut self,
        handle: crate::document_runtime::DomHandle,
        message: String,
    ) {
        self.clear_pending_service_worker_child_client(handle);
        let Some(continuation) = self
            .child_browsing_contexts
            .get_mut(&handle)
            .and_then(|entry| entry.take_pending_service_worker_client_navigation())
        else {
            return;
        };
        self.browser_context_runtime
            .service_worker_runtime()
            .enqueue_client_navigate_completed(
                crate::types::ServiceWorkerClientNavigateCompletion {
                    request_id: continuation.request_id,
                    source_version_id: continuation.source_version_id,
                    source_run: continuation.source_run,
                    result: Err(
                        crate::service_worker_runtime::ServiceWorkerClientNavigateError::type_error(
                            message,
                        ),
                    ),
                },
            );
    }

    pub(crate) fn service_worker_client_id_for_window_fetch(
        &self,
        owner_child_window: Option<crate::document_runtime::DomHandle>,
    ) -> ServiceWorkerClientId {
        owner_child_window
            .and_then(|handle| self.frame_owner_service_worker_client_id_for_child(handle))
            .unwrap_or(self.service_worker_client_id)
    }

    pub(crate) fn service_worker_client_id_for_worker_owner(
        &self,
        owner: WorkerOwnerScope,
    ) -> ServiceWorkerClientId {
        match owner {
            WorkerOwnerScope::Top => self.service_worker_client_id,
            WorkerOwnerScope::Child(handle) => self
                .frame_owner_service_worker_client_id_for_child(handle)
                .unwrap_or(self.service_worker_client_id),
            WorkerOwnerScope::LightweightPopup(popup_id) => self
                .service_worker_popup_clients
                .get(&popup_id)
                .copied()
                .unwrap_or(self.service_worker_client_id),
        }
    }

    pub(crate) fn service_worker_client_id_for_subresource_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> ServiceWorkerClientId {
        self.service_worker_client_id_for_window_owner(owner)
            .unwrap_or(self.service_worker_client_id)
    }

    fn service_worker_client_id_for_window_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<ServiceWorkerClientId> {
        match owner {
            OwnerDispatchScope::Top => Some(self.service_worker_client_id),
            OwnerDispatchScope::Child(handle) => {
                self.frame_owner_service_worker_client_id_for_child(handle)
            }
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.service_worker_popup_clients.get(&popup_id).copied()
            }
        }
    }

    fn frame_owner_service_worker_client_id_for_child(
        &self,
        handle: crate::document_runtime::DomHandle,
    ) -> Option<ServiceWorkerClientId> {
        self.frame_owner_current_child_snapshot(handle)
            .and_then(|snapshot| snapshot.settings.service_worker_client_id)
    }

    pub(crate) fn unregister_service_worker_popup_client(&mut self, popup_id: u64) {
        if let Some(client_id) = self.service_worker_popup_clients.remove(&popup_id) {
            self.browser_context_runtime
                .unregister_service_worker_client(client_id);
        }
        self.pending_service_worker_clients_open_window_popups
            .remove(&popup_id);
    }

    pub(crate) fn unregister_all_service_worker_popup_clients(&mut self) {
        for (_, client_id) in self.service_worker_popup_clients.drain() {
            self.browser_context_runtime
                .unregister_service_worker_client(client_id);
        }
        self.pending_service_worker_clients_open_window_popups
            .clear();
    }

    pub(crate) fn begin_service_worker_clients_open_window_popup(
        &mut self,
        popup_id: u64,
        document_url: Url,
        request_id: ServiceWorkerClientsOpenWindowRequestId,
        source_version_id: ServiceWorkerVersionId,
        source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    ) {
        let Some(document_owner) = self.current_lightweight_popup_document_owner(popup_id) else {
            tracing::warn!(
                popup_id,
                ?request_id,
                "resolved service worker clients.openWindow as null without a committed popup document"
            );
            self.browser_context_runtime
                .service_worker_runtime()
                .enqueue_clients_open_window_completed(
                    crate::types::ServiceWorkerClientsOpenWindowCompletion {
                        request_id,
                        source_version_id,
                        source_run,
                        result: Ok(None),
                    },
                );
            return;
        };
        let pending = PendingServiceWorkerClientsOpenWindowPopup {
            request_id,
            source_version_id,
            source_run,
            document_owner,
        };
        if self
            .register_or_update_service_worker_popup_client(document_owner, document_url, None)
            .is_none()
        {
            self.dispatch_service_worker_clients_open_window_popup_result(pending, Ok(None));
            return;
        }
        if self.lightweight_popup_has_pending_document_load(popup_id) {
            self.pending_service_worker_clients_open_window_popups
                .insert(popup_id, pending);
            return;
        }
        let result = self.service_worker_clients_open_window_popup_result(&pending);
        self.dispatch_service_worker_clients_open_window_popup_result(pending, result);
    }

    pub(crate) fn finish_service_worker_clients_open_window_popup(
        &mut self,
        document_owner: crate::native_bridge::LightweightPopupDocumentOwner,
    ) {
        let popup_id = document_owner.popup_id();
        let Some(pending) = self
            .pending_service_worker_clients_open_window_popups
            .get(&popup_id)
            .filter(|pending| pending.document_owner == document_owner)
            .cloned()
        else {
            return;
        };
        self.pending_service_worker_clients_open_window_popups
            .remove(&popup_id);
        let result = self.service_worker_clients_open_window_popup_result(&pending);
        self.dispatch_service_worker_clients_open_window_popup_result(pending, result);
    }

    pub(crate) fn finish_service_worker_clients_open_window_popup_with_null_for_owner(
        &mut self,
        document_owner: crate::native_bridge::LightweightPopupDocumentOwner,
    ) {
        let popup_id = document_owner.popup_id();
        let Some(pending) = self
            .pending_service_worker_clients_open_window_popups
            .get(&popup_id)
            .filter(|pending| pending.document_owner == document_owner)
            .cloned()
        else {
            return;
        };
        self.pending_service_worker_clients_open_window_popups
            .remove(&popup_id);
        self.dispatch_service_worker_clients_open_window_popup_result(pending, Ok(None));
    }

    fn service_worker_clients_open_window_popup_result(
        &self,
        pending: &PendingServiceWorkerClientsOpenWindowPopup,
    ) -> Result<Option<ServiceWorkerClientSnapshot>, ServiceWorkerClientsOpenWindowError> {
        if !self.lightweight_popup_document_owner_is_current(pending.document_owner) {
            tracing::debug!(
                document_owner = ?pending.document_owner,
                "resolved stale service worker clients.openWindow popup as null"
            );
            return Ok(None);
        }
        let popup_id = pending.document_owner.popup_id();
        let Some(client_id) = self.service_worker_popup_clients.get(&popup_id).copied() else {
            return Ok(None);
        };
        self.browser_context_runtime
            .service_worker_runtime()
            .client_navigate_result_for_current_window_client(
                pending.source_version_id,
                client_id,
                Vec::new(),
            )
            .map_err(|error| match error {
                crate::service_worker_runtime::ServiceWorkerClientNavigateError::TypeError(
                    message,
                ) => ServiceWorkerClientsOpenWindowError::type_error(message),
            })
    }

    fn dispatch_service_worker_clients_open_window_popup_result(
        &self,
        pending: PendingServiceWorkerClientsOpenWindowPopup,
        result: Result<Option<ServiceWorkerClientSnapshot>, ServiceWorkerClientsOpenWindowError>,
    ) {
        self.browser_context_runtime
            .service_worker_runtime()
            .enqueue_clients_open_window_completed(
                crate::types::ServiceWorkerClientsOpenWindowCompletion {
                    request_id: pending.request_id,
                    source_version_id: pending.source_version_id,
                    source_run: pending.source_run,
                    result,
                },
            );
    }

    pub(crate) fn service_worker_get_registration_url(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        request_context: &ServiceWorkerWindowRequestContext,
        client_url: &str,
    ) -> Result<Url, crate::service_worker_runtime::ServiceWorkerClientUrlError> {
        let owner = request_context.owner().dispatch_scope();
        // URL resolution follows the receiver Window's current API base URL.
        // Its authority stays with the native environment origin, including
        // an inherited about:blank origin and a cross-origin <base> element.
        let base = crate::network_host::subresource_api_base_url(scope, self, owner)
            .ok_or(crate::service_worker_runtime::ServiceWorkerClientUrlError::Invalid)?;
        let origin = self
            .window_document_origin(owner)
            .map(|origin| moli_url::WebOrigin::from_serialized(&origin))
            .unwrap_or(moli_url::WebOrigin::Opaque);
        crate::service_worker_runtime::service_worker_client_url(&base, &origin, client_url)
    }

    pub(crate) fn queue_service_worker_registration_lookup(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        request_context: &ServiceWorkerWindowRequestContext,
        result_dispatch_scope: OwnerDispatchScope,
        result_container: v8::Local<'_, v8::Object>,
        client_url: Option<&Url>,
    ) -> bool {
        let Some(result_owner) =
            self.service_worker_window_owner_for_dispatch_scope(result_dispatch_scope)
        else {
            return false;
        };
        let result_window = result_owner.window_document_owner().window_identity();
        let Some(environment) = self.service_worker_window_environments.get(&result_window) else {
            return false;
        };
        let observer = environment.subscription.clone();
        let (request_id, document_owner, completion_tx) = self
            .register_pending_service_worker_registration(
                scope,
                resolver,
                result_owner,
                result_container,
            );
        let storage_key = request_context.serialized_storage_key();
        self.browser_context_runtime
            .service_worker_runtime()
            .queue_registration_lookup(
                request_context.document_url(),
                &storage_key,
                client_url,
                &observer,
                request_id,
                document_owner,
                completion_tx,
            );
        true
    }

    pub(crate) fn service_worker_controller_for_fetch(
        &self,
        client_id: ServiceWorkerClientId,
        document_url: &Url,
        request_url: &Url,
    ) -> Option<ServiceWorkerControlState> {
        if self
            .current_main_document_resource_loader()
            .is_some_and(|loader| loader.request_client().bypass_service_worker())
        {
            return None;
        }
        self.browser_context_runtime
            .service_worker_controller_for_fetch(client_id, request_url)
            .or_else(|| {
                self.service_worker_control
                    .as_ref()
                    .filter(|state| state.controls_document(document_url))
                    .cloned()
            })
    }

    pub(crate) fn dispatch_service_worker_fetch(
        &self,
        dispatch: ServiceWorkerFetchDispatch,
    ) -> bool {
        use crate::service_worker_runtime::ServiceWorkerRequestDestination as Destination;
        use moli_fetch::BrowserRequestMetadata as Metadata;
        let metadata = match dispatch.request.destination {
            Destination::Script => Some(Metadata::Script),
            Destination::Style => Some(Metadata::Style),
            Destination::Image => Some(Metadata::Image),
            Destination::Font => Some(Metadata::Font),
            Destination::Track => Some(Metadata::TextTrack),
            Destination::Empty => Some(Metadata::Fetch),
            _ => None,
        };
        if let Some(metadata) = metadata {
            let mut request = moli_fetch::Request::new_browser(
                &dispatch.request.method,
                dispatch.request.url.clone(),
                dispatch.request.body.clone(),
                moli_fetch::RequestHeaders::from_byte_strings(&dispatch.request.headers)
                    .expect("service worker request headers are ByteStrings"),
                dispatch.network_context.request_origin.clone(),
            )
            .with_initiator_url(&dispatch.network_context.document_url)
            .with_request_mode(dispatch.request.request_mode)
            .with_credentials_mode(dispatch.request.credentials_mode)
            .with_browser_request_metadata(metadata)
            .with_subresource_request_metadata(
                moli_fetch::SubresourceRequestMetadata {
                    integrity: Some(dispatch.request.metadata.integrity.clone()),
                    ..Default::default()
                },
            );
            if dispatch.request.metadata.link_preload {
                request = request.with_link_preload();
            }
            if let Some(preload) = dispatch.request_client.consume_document_preload(&request) {
                dispatch.resource_task_runner.spawn(async move {
                    let completion = preload.into_completion(dispatch.internal_id, request).await;
                    let _ = dispatch.completion_tx.send_async_subresource(completion);
                });
                return true;
            }
        }
        self.browser_context_runtime
            .dispatch_service_worker_fetch(dispatch)
    }

    pub(crate) fn capture_service_worker_window_client_state(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: OwnerDispatchScope,
        document: crate::document_runtime::DomHandle,
    ) -> crate::service_worker_runtime::ServiceWorkerWindowClientState {
        use crate::service_worker_runtime::{
            ServiceWorkerClientVisibilityState, ServiceWorkerWindowClientState,
        };
        let focused = self.document_has_focus(document);
        if focused && self.window_last_focus_order(owner).is_none() {
            self.note_window_focus_changes();
        }
        let frame_type = match owner {
            OwnerDispatchScope::Child(_) => ServiceWorkerClientFrameType::Nested,
            OwnerDispatchScope::Top if self.top_window_opener(scope).is_some() => {
                ServiceWorkerClientFrameType::Auxiliary
            }
            OwnerDispatchScope::LightweightPopup(id)
                if self.lightweight_popup_opener_endpoint(id).is_some() =>
            {
                ServiceWorkerClientFrameType::Auxiliary
            }
            _ => ServiceWorkerClientFrameType::TopLevel,
        };
        ServiceWorkerWindowClientState {
            frame_type,
            visibility_state: if self.document_activity().visible {
                ServiceWorkerClientVisibilityState::Visible
            } else {
                ServiceWorkerClientVisibilityState::Hidden
            },
            focused,
            last_focus_order: self.window_last_focus_order(owner),
            ancestor_origins: match owner {
                OwnerDispatchScope::Child(handle) => self
                    .child_browsing_context_ancestor_origins(handle)
                    .expect("a current child Document has an ancestor origins snapshot"),
                OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => Vec::new(),
            },
        }
    }

    pub(crate) fn dispatch_service_worker_message(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        version_id: ServiceWorkerVersionId,
        owner: OwnerDispatchScope,
        payload: V8StructuredClonePayload,
    ) -> bool {
        let Some((source_client_id, document)) = (match owner {
            OwnerDispatchScope::Top => {
                Some((self.service_worker_client_id, self.document_handle()))
            }
            OwnerDispatchScope::Child(handle) => self
                .child_browsing_contexts
                .get(&handle)
                .and_then(|entry| entry.service_worker_client_id())
                .zip(self.child_browsing_context_document_handle(handle)),
            OwnerDispatchScope::LightweightPopup(popup_id) => self
                .service_worker_popup_clients
                .get(&popup_id)
                .copied()
                .zip(self.lightweight_popup_document_handle(popup_id)),
        }) else {
            return false;
        };
        let source_origin = self.window_document_origin(owner);
        let source_window_state =
            self.capture_service_worker_window_client_state(scope, owner, document);
        // Only immutable native data crosses to the worker. In particular,
        // updating this message's source must not rewrite older Client objects
        // or the registry's independently maintained lifecycle state.
        self.browser_context_runtime
            .dispatch_service_worker_message(
                version_id,
                source_client_id,
                source_origin,
                source_window_state,
                payload,
            )
    }

    pub(crate) fn service_worker_fetch_request(
        &self,
        client_id: ServiceWorkerClientId,
        url: Url,
        method: String,
        headers: impl Into<moli_fetch::RequestHeaders>,
        body: Option<bytes::Bytes>,
        destination: ServiceWorkerRequestDestination,
        request_mode: moli_fetch::RequestMode,
        credentials_mode: moli_fetch::RequestCredentialsMode,
        redirect_mode: moli_fetch::RequestRedirectMode,
        priority: Option<moli_fetch::FetchPriorityHint>,
        metadata: ServiceWorkerFetchRequestMetadata,
    ) -> ServiceWorkerFetchRequest {
        ServiceWorkerFetchRequest {
            body_stream: None,
            client_id: Some(client_id),
            resulting_client_id: None,
            url,
            method,
            headers: headers.into().to_byte_strings(),
            body,
            destination,
            request_mode,
            credentials_mode,
            redirect_mode,
            priority,
            is_reload: false,
            metadata,
        }
    }
}
