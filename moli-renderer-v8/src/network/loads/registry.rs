use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use moli_fetch::FetchCancelHandle;
use parking_lot::Mutex;

use super::keepalive::{KeepaliveBodyBudget, KeepaliveBodyReservation};

use crate::{
    network::{BrowserResourceRuntime, RendererResourceTaskRunner, ResourceRequestClient},
    types::SubresourceResourceType,
};

static NEXT_RESOURCE_LOAD_ID: AtomicU64 = AtomicU64::new(0);
static NEXT_RESOURCE_LOAD_REGISTRY_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ResourceLoadId(u64);

impl ResourceLoadId {
    fn next() -> Self {
        Self(
            NEXT_RESOURCE_LOAD_ID
                .fetch_add(1, Ordering::Relaxed)
                .checked_add(1)
                .expect("resource load id exhausted"),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResourceLoadDisposition {
    Ordinary,
    /// A discarded Document consumer cannot keep this load across document.open().
    Document,
    Keepalive {
        body_bytes: usize,
    },
}

impl ResourceLoadDisposition {
    pub(crate) fn is_keepalive(self) -> bool {
        matches!(self, Self::Keepalive { .. })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResourceLoadKind {
    Document,
    Script,
    Stylesheet,
    Image,
    Font,
    Media,
    TextTrack,
    Fetch,
    Xhr,
    EventSource,
    Beacon,
    CspReport,
    WebSocket,
    WebTransport,
    Dictionary,
    Manifest,
}

impl From<SubresourceResourceType> for ResourceLoadKind {
    fn from(resource_type: SubresourceResourceType) -> Self {
        match resource_type {
            SubresourceResourceType::Document => Self::Document,
            SubresourceResourceType::Script => Self::Script,
            SubresourceResourceType::Stylesheet => Self::Stylesheet,
            SubresourceResourceType::Image => Self::Image,
            SubresourceResourceType::Font => Self::Font,
            SubresourceResourceType::Audio
            | SubresourceResourceType::Video
            | SubresourceResourceType::Media => Self::Media,
            SubresourceResourceType::TextTrack => Self::TextTrack,
            SubresourceResourceType::Fetch => Self::Fetch,
            SubresourceResourceType::Xhr => Self::Xhr,
            SubresourceResourceType::EventSource => Self::EventSource,
            SubresourceResourceType::Ping => Self::Beacon,
            SubresourceResourceType::CspReport => Self::CspReport,
            SubresourceResourceType::WebSocket => Self::WebSocket,
            SubresourceResourceType::Dictionary => Self::Dictionary,
            SubresourceResourceType::Manifest => Self::Manifest,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceLoadRegistryDiagnostics {
    pub(crate) registry_id: u64,
    pub(crate) active_ordinary_load_count: usize,
    pub(crate) active_keepalive_load_count: usize,
    pub(crate) detached: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ResourceLoadRetirement {
    pub(crate) ordinary_load_count: usize,
    pub(crate) keepalive_load_count: usize,
}

struct ResourceLoadRegistryState {
    detached: bool,
    loads: HashMap<ResourceLoadId, Weak<ResourceLoadRegistration>>,
    keepalive_body_budget: KeepaliveBodyBudget,
}

struct ResourceLoadRegistryInner {
    id: u64,
    task_runner: RendererResourceTaskRunner,
    state: Mutex<ResourceLoadRegistryState>,
}

/// Context-owned registry for every load started by one Document or Worker.
///
/// The registry owns no V8 or DOM values. Async state keeps a
/// [`ResourceLoadLease`]; context retirement walks the weak registrations,
/// cancels ordinary transport, and transfers only explicitly marked keepalive
/// transport to the browser-runtime registry. It intentionally does not own a
/// browser runtime itself: a live context may replace its request client, while
/// each lease must retain the exact runtime captured when that request began.
#[derive(Clone)]
pub(crate) struct ResourceLoadRegistry {
    inner: Arc<ResourceLoadRegistryInner>,
}

impl ResourceLoadRegistry {
    pub(crate) fn new(task_runner: RendererResourceTaskRunner) -> Self {
        Self {
            inner: Arc::new(ResourceLoadRegistryInner {
                id: NEXT_RESOURCE_LOAD_REGISTRY_ID
                    .fetch_add(1, Ordering::Relaxed)
                    .checked_add(1)
                    .expect("resource load registry id exhausted"),
                task_runner,
                state: Mutex::new(ResourceLoadRegistryState {
                    detached: false,
                    loads: HashMap::new(),
                    keepalive_body_budget: KeepaliveBodyBudget::default(),
                }),
            }),
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.inner.id
    }

    pub(crate) fn task_runner(&self) -> RendererResourceTaskRunner {
        self.inner.task_runner.clone()
    }

    pub(crate) fn cancel_document_loads(&self) -> usize {
        let loads = self
            .inner
            .state
            .lock()
            .loads
            .values()
            .filter_map(Weak::upgrade)
            .filter(|load| load.disposition == ResourceLoadDisposition::Document)
            .collect::<Vec<_>>();
        for load in &loads {
            load.cancel();
        }
        loads.len()
    }

    pub(crate) fn register(
        &self,
        kind: ResourceLoadKind,
        disposition: ResourceLoadDisposition,
        request_client: ResourceRequestClient,
        cancel_handle: Option<FetchCancelHandle>,
    ) -> Option<ResourceLoadLease> {
        let mut state = self.inner.state.lock();
        if state.detached {
            return None;
        }
        let body_reservation = match disposition {
            ResourceLoadDisposition::Ordinary | ResourceLoadDisposition::Document => None,
            ResourceLoadDisposition::Keepalive { body_bytes } => {
                Some(state.keepalive_body_budget.reserve(body_bytes)?)
            }
        };
        let registration = self.new_registration(
            kind,
            disposition,
            request_client,
            cancel_handle,
            false,
            body_reservation,
        );
        state
            .loads
            .insert(registration.id, Arc::downgrade(&registration));
        Some(ResourceLoadLease { registration })
    }

    /// Registers a network-only keepalive spawned from an already detached
    /// request context.
    ///
    /// This record deliberately bypasses the context registry: it can be
    /// created while `begin_detach()` is transitioning the owner, and it must
    /// never regain a Document/Worker completion route.
    pub(crate) fn register_detached_keepalive(
        &self,
        kind: ResourceLoadKind,
        body_bytes: usize,
        request_client: ResourceRequestClient,
        cancel_handle: Option<FetchCancelHandle>,
    ) -> Option<ResourceLoadLease> {
        let body_reservation = self
            .inner
            .state
            .lock()
            .keepalive_body_budget
            .reserve(body_bytes)?;
        let registration = self.new_registration(
            kind,
            ResourceLoadDisposition::Keepalive { body_bytes },
            request_client,
            cancel_handle,
            true,
            Some(body_reservation),
        );
        let cancel_handle = registration.lifecycle.lock().cancel_handle.clone();
        registration
            .browser_runtime
            .register_detached_keepalive_load(registration.id, registration.kind, cancel_handle);
        Some(ResourceLoadLease { registration })
    }

    fn new_registration(
        &self,
        kind: ResourceLoadKind,
        disposition: ResourceLoadDisposition,
        request_client: ResourceRequestClient,
        cancel_handle: Option<FetchCancelHandle>,
        detached_keepalive: bool,
        body_reservation: Option<KeepaliveBodyReservation>,
    ) -> Arc<ResourceLoadRegistration> {
        let id = ResourceLoadId::next();
        let browser_runtime = request_client.browser_resource_runtime();
        let task_runner = request_client.resource_task_runner();
        Arc::new(ResourceLoadRegistration {
            id,
            kind,
            disposition,
            request_client,
            browser_runtime,
            task_runner,
            lifecycle: Mutex::new(ResourceLoadLifecycle {
                #[cfg(any(test, feature = "devtools"))]
                auth_retry_budget: moli_fetch::AuthRetryBudget::default(),
                cancel_handle,
                consumer_cancel: None,
                network: None,
                detached_keepalive,
                registry: Arc::downgrade(&self.inner),
                body_reservation,
            }),
            cancelled: AtomicBool::new(false),
            finished: AtomicBool::new(false),
        })
    }

    /// Seals this registry and transfers its existing loads to a replacement
    /// Document authority without changing their captured request policy.
    ///
    /// `document.open()` replaces Moli's exact Document owner
    /// while preserving the LocalWindow and its active fetch group. New loads
    /// must use the replacement Document's policy, but already-started Fetch,
    /// XHR, image, and WebSocket work must remain cancellable with that same
    /// LocalWindow. Moving only the lifecycle registration preserves both
    /// requirements: request clients and completion state stay untouched.
    pub(crate) fn transfer_existing_loads_to(&self, replacement: &Self) -> usize {
        assert_ne!(
            self.id(),
            replacement.id(),
            "resource loads require a distinct replacement registry"
        );
        assert!(
            self.inner
                .task_runner
                .shares_executor_with(&replacement.inner.task_runner),
            "replacement registry must share the source resource task runner"
        );

        let (registrations, keepalive_body_budget) = {
            let mut source = self.inner.state.lock();
            assert!(
                !source.detached,
                "only an active resource registry can be superseded"
            );
            source.detached = true;
            let registrations = source
                .loads
                .drain()
                .filter_map(|(_, registration)| registration.upgrade())
                .collect::<Vec<_>>();
            (registrations, source.keepalive_body_budget.clone())
        };

        let replacement_registry = Arc::downgrade(&replacement.inner);
        let mut transferred = Vec::with_capacity(registrations.len());
        for registration in registrations {
            if registration.finished.load(Ordering::Acquire)
                || registration.cancelled.load(Ordering::Acquire)
            {
                continue;
            }
            {
                let mut lifecycle = registration.lifecycle.lock();
                if registration.finished.load(Ordering::Acquire)
                    || registration.cancelled.load(Ordering::Acquire)
                {
                    continue;
                }
                lifecycle.registry = replacement_registry.clone();
            }
            transferred.push(registration);
        }

        // Never hold the target registry lock while acquiring a load's
        // lifecycle lock. Completion and cancellation acquire those locks in
        // the opposite order (lifecycle, then registry) when removing
        // themselves. Publishing in a second phase keeps that order acyclic.
        let mut target = replacement.inner.state.lock();
        assert!(
            !target.detached,
            "resource loads cannot transfer into a detached registry"
        );
        // document.open() keeps the LocalWindow's Fetch group. Existing
        // reservations retain this same counter through completion, even
        // though their lifecycle registration moves to the new authority.
        assert!(
            target.keepalive_body_budget.is_empty(),
            "replacement authority must not already own a different keepalive budget"
        );
        target.keepalive_body_budget = keepalive_body_budget;
        let mut published = 0;
        for registration in transferred {
            if registration.finished.load(Ordering::Acquire)
                || registration.cancelled.load(Ordering::Acquire)
            {
                continue;
            }
            target
                .loads
                .insert(registration.id, Arc::downgrade(&registration));
            published += 1;
        }
        published
    }

    pub(crate) fn cancel_loads_of_kind(&self, kind: ResourceLoadKind) {
        let registrations = self
            .inner
            .state
            .lock()
            .loads
            .values()
            .filter_map(Weak::upgrade)
            .filter(|registration| registration.kind == kind)
            .collect::<Vec<_>>();
        for registration in registrations {
            registration.cancel();
        }
    }

    pub(crate) fn begin_detach(&self) -> ResourceLoadRetirement {
        let registrations = {
            let mut state = self.inner.state.lock();
            if state.detached {
                return ResourceLoadRetirement::default();
            }
            state.detached = true;
            let registrations = state
                .loads
                .values()
                .filter_map(Weak::upgrade)
                .collect::<Vec<_>>();
            state.loads.clear();
            registrations
        };

        let mut retirement = ResourceLoadRetirement::default();
        for registration in registrations {
            match registration.disposition {
                ResourceLoadDisposition::Ordinary | ResourceLoadDisposition::Document => {
                    retirement.ordinary_load_count += 1;
                    registration.cancel();
                }
                ResourceLoadDisposition::Keepalive { .. } => {
                    retirement.keepalive_load_count += 1;
                    registration.detach_keepalive();
                }
            }
        }
        retirement
    }

    pub(crate) fn diagnostics(&self) -> ResourceLoadRegistryDiagnostics {
        let mut state = self.inner.state.lock();
        state
            .loads
            .retain(|_, registration| registration.strong_count() > 0);
        let mut diagnostics = ResourceLoadRegistryDiagnostics {
            registry_id: self.id(),
            detached: state.detached,
            ..ResourceLoadRegistryDiagnostics::default()
        };
        for registration in state.loads.values().filter_map(Weak::upgrade) {
            match registration.disposition {
                ResourceLoadDisposition::Ordinary | ResourceLoadDisposition::Document => {
                    diagnostics.active_ordinary_load_count += 1;
                }
                ResourceLoadDisposition::Keepalive { .. } => {
                    diagnostics.active_keepalive_load_count += 1;
                }
            }
        }
        diagnostics
    }
}

struct ResourceLoadLifecycle {
    body_reservation: Option<KeepaliveBodyReservation>,
    #[cfg(any(test, feature = "devtools"))]
    auth_retry_budget: moli_fetch::AuthRetryBudget,
    cancel_handle: Option<FetchCancelHandle>,
    consumer_cancel: Option<Box<dyn FnOnce() + Send + 'static>>,
    network: Option<super::network::ResourceLoadNetwork>,
    detached_keepalive: bool,
    registry: Weak<ResourceLoadRegistryInner>,
}

struct ResourceLoadRegistration {
    id: ResourceLoadId,
    kind: ResourceLoadKind,
    disposition: ResourceLoadDisposition,
    request_client: ResourceRequestClient,
    browser_runtime: BrowserResourceRuntime,
    task_runner: RendererResourceTaskRunner,
    lifecycle: Mutex<ResourceLoadLifecycle>,
    cancelled: AtomicBool,
    finished: AtomicBool,
}

impl ResourceLoadRegistration {
    fn cancel(&self) {
        let (cancel_handle, consumer_cancel, detached_keepalive, registry, body_reservation) = {
            let mut lifecycle = self.lifecycle.lock();
            // Even repeated cancellation must wait for a claimed terminal to
            // enter the output port before retirement can close that port.
            if self.finished.load(Ordering::Acquire) || self.cancelled.swap(true, Ordering::AcqRel)
            {
                return;
            }
            if let Some(network) = lifecycle.network.take() {
                network.finish(Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()), None);
            }
            (
                lifecycle.cancel_handle.take(),
                lifecycle.consumer_cancel.take(),
                lifecycle.detached_keepalive,
                lifecycle.registry.clone(),
                lifecycle.body_reservation.take(),
            )
        };
        drop(body_reservation);
        if let Some(cancel_handle) = cancel_handle {
            cancel_handle.cancel();
        }
        if let Some(consumer_cancel) = consumer_cancel {
            consumer_cancel();
        }
        if let Some(registry) = registry.upgrade() {
            registry.state.lock().loads.remove(&self.id);
        }
        if detached_keepalive {
            self.browser_runtime.remove_detached_keepalive_load(self.id);
        }
    }

    fn detach_keepalive(&self) {
        if self.finished.load(Ordering::Acquire) || self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let cancel_handle = {
            let mut lifecycle = self.lifecycle.lock();
            if lifecycle.detached_keepalive {
                return;
            }
            lifecycle.detached_keepalive = true;
            lifecycle.consumer_cancel.take();
            lifecycle.cancel_handle.clone()
        };
        self.browser_runtime
            .register_detached_keepalive_load(self.id, self.kind, cancel_handle);
        // `finish()` or `cancel()` can win after the lifecycle flag is stored
        // but before the detached registry insertion. Recheck after insertion
        // so that either interleaving removes the browser-owned tail.
        if self.finished.load(Ordering::Acquire) || self.cancelled.load(Ordering::Acquire) {
            self.browser_runtime.remove_detached_keepalive_load(self.id);
        }
    }

    fn finish(&self) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        let (detached_keepalive, registry, body_reservation) = {
            let mut lifecycle = self.lifecycle.lock();
            lifecycle.consumer_cancel.take();
            (
                lifecycle.detached_keepalive,
                lifecycle.registry.clone(),
                lifecycle.body_reservation.take(),
            )
        };
        drop(body_reservation);
        if let Some(registry) = registry.upgrade() {
            registry.state.lock().loads.remove(&self.id);
        }
        if detached_keepalive {
            self.browser_runtime.remove_detached_keepalive_load(self.id);
        }
    }
}

impl Drop for ResourceLoadRegistration {
    fn drop(&mut self) {
        self.finish();
        if let Some(network) = self.lifecycle.get_mut().network.take() {
            network.finish(Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()), None);
        }
    }
}

/// Movable request authority retained through pending, running, response
/// interception, authentication and streaming states.
///
/// Clones represent the same logical consumer. Context retirement invalidates
/// all clones at once; the last clone completing removes the registry entry.
#[derive(Clone)]
pub(crate) struct ResourceLoadLease {
    registration: Arc<ResourceLoadRegistration>,
}

impl ResourceLoadLease {
    pub(crate) fn interception_context(
        &self,
    ) -> Option<(
        crate::network::interception_output::ResourceInterceptionContext,
        Option<String>,
        url::Url,
    )> {
        self.registration
            .lifecycle
            .lock()
            .network
            .as_ref()?
            .interception_context()
    }

    pub(crate) fn network_request_handle(
        &self,
    ) -> Option<crate::types::SubresourceNetworkRequestHandle> {
        self.registration
            .lifecycle
            .lock()
            .network
            .as_ref()
            .map(super::network::ResourceLoadNetwork::handle)
    }

    pub(crate) fn begin_network(
        &self,
        output: crate::network::ResourceNetworkOutput,
        request: impl FnOnce(
            crate::types::SubresourceNetworkRequestHandle,
        ) -> crate::types::SubresourceRequestSnapshot,
    ) -> Option<crate::types::SubresourceNetworkRequestHandle> {
        let mut lifecycle = self.registration.lifecycle.lock();
        if let Some(network) = &lifecycle.network {
            return Some(network.handle());
        }
        if self.is_cancelled() || self.registration.finished.load(Ordering::Acquire) {
            return None;
        }
        let handle = crate::network::interception_control::next_subresource_network_handle();
        // Publish admission while holding the same lock used by cancellation:
        // a terminal cannot overtake the request start.
        lifecycle.network = Some(super::network::ResourceLoadNetwork::start(
            output,
            request(handle),
        ));
        Some(handle)
    }

    pub(crate) fn begin_network_request(
        &self,
        output: crate::network::ResourceNetworkOutput,
        frame_id: Option<String>,
        document_url: url::Url,
        request: &moli_fetch::Request,
        resource_type: SubresourceResourceType,
        initiator: crate::types::SubresourceRequestInitiatorType,
    ) -> Option<crate::types::SubresourceNetworkRequestHandle> {
        let (headers, cookie_report) = self
            .request_client()
            .prepare_subresource_request_observation(request.clone());
        self.begin_network(output, |handle| {
            crate::types::SubresourceRequestSnapshot::new(
                handle,
                frame_id,
                document_url,
                request.url.clone(),
                request.method.clone(),
                headers,
                request
                    .body
                    .as_ref()
                    .map(|body| String::from_utf8_lossy(body).into_owned()),
                resource_type,
                initiator,
                cookie_report,
            )
            .with_request_body_bytes(request.body.clone())
            .with_load_metadata(Some(request.load_metadata()))
        })
    }

    pub(crate) fn publish_network(&self, item: crate::types::ScriptNetworkOutputItem) -> bool {
        self.registration
            .lifecycle
            .lock()
            .network
            .as_ref()
            .is_some_and(|network| network.publish(item))
    }

    pub(crate) fn finish_network(
        &self,
        result: Result<&moli_fetch::Response, String>,
        body: Option<crate::types::SubresourceResponseBody>,
    ) {
        // Retirement synchronizes on this lock. Keep it until both response
        // and terminal facts are enqueued, not just until publication is claimed.
        let mut lifecycle = self.registration.lifecycle.lock();
        if let Some(network) = lifecycle.network.take() {
            network.finish(
                if self.is_cancelled() {
                    Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned())
                } else {
                    result
                },
                body,
            );
        }
    }

    #[cfg(any(test, feature = "devtools"))]
    /// Lease clones and authentication continuations belong to the same request.
    pub(crate) fn try_restart_with_auth(&self) -> bool {
        self.registration
            .lifecycle
            .lock()
            .auth_retry_budget
            .try_restart()
    }

    pub(crate) fn registry_id(&self) -> u64 {
        self.registration
            .lifecycle
            .lock()
            .registry
            .upgrade()
            .map_or(0, |registry| registry.id)
    }

    pub(crate) fn kind(&self) -> ResourceLoadKind {
        self.registration.kind
    }

    pub(crate) fn disposition(&self) -> ResourceLoadDisposition {
        self.registration.disposition
    }

    pub(crate) fn request_client(&self) -> ResourceRequestClient {
        self.registration.request_client.clone()
    }

    pub(crate) fn task_runner(&self) -> RendererResourceTaskRunner {
        self.registration.task_runner.clone()
    }

    pub(crate) fn network_offline(&self) -> bool {
        self.registration
            .request_client
            .page_network_policy()
            .snapshot()
            .network_offline()
    }

    pub(crate) fn attach_cancel_handle(&self, cancel_handle: FetchCancelHandle) {
        let (cancel_immediately, detached_keepalive) = {
            let mut lifecycle = self.registration.lifecycle.lock();
            if self.registration.cancelled.load(Ordering::Acquire)
                || self.registration.finished.load(Ordering::Acquire)
            {
                (true, false)
            } else {
                lifecycle.cancel_handle = Some(cancel_handle.clone());
                (false, lifecycle.detached_keepalive)
            }
        };
        if cancel_immediately {
            cancel_handle.cancel();
            return;
        }
        if detached_keepalive {
            self.registration
                .browser_runtime
                .attach_detached_keepalive_cancel_handle(self.registration.id, cancel_handle);
        }
    }

    pub(crate) fn fetch_cancel_handle(&self) -> Option<FetchCancelHandle> {
        self.registration.lifecycle.lock().cancel_handle.clone()
    }

    pub(crate) fn attach_consumer_cancel(&self, consumer_cancel: impl FnOnce() + Send + 'static) {
        let mut consumer_cancel = Some(consumer_cancel);
        let cancel_immediately = {
            let mut lifecycle = self.registration.lifecycle.lock();
            if self.registration.cancelled.load(Ordering::Acquire)
                || self.registration.finished.load(Ordering::Acquire)
            {
                true
            } else {
                assert!(
                    lifecycle.consumer_cancel.is_none(),
                    "resource load may own only one context consumer cancellation hook"
                );
                lifecycle.consumer_cancel = Some(Box::new(
                    consumer_cancel.take().expect("consumer cancellation hook"),
                ));
                false
            }
        };
        if cancel_immediately {
            consumer_cancel.take().expect("consumer cancellation hook")();
        }
    }

    /// Ends one asynchronous consumer before the next stage takes this lease.
    /// Retirement still marks the lease cancelled, so a subsequent attachment
    /// observes cancellation even when retirement wins during the handoff.
    pub(crate) fn release_consumer_cancel(&self) {
        let previous = self.registration.lifecycle.lock().consumer_cancel.take();
        drop(previous);
    }

    pub(crate) fn cancel(&self) {
        self.registration.cancel();
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.registration.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn cancel_if_response_pending(&self) -> bool {
        let should_cancel = self
            .registration
            .lifecycle
            .lock()
            .cancel_handle
            .as_ref()
            .is_none_or(FetchCancelHandle::cancel_if_response_pending);
        if should_cancel {
            self.cancel();
        }
        should_cancel
    }

    pub(crate) fn response_timing(&self) -> Option<moli_fetch::FetchResponseTiming> {
        self.registration
            .lifecycle
            .lock()
            .cancel_handle
            .as_ref()
            .map(FetchCancelHandle::response_timing)
    }

    pub(crate) fn is_detached_keepalive(&self) -> bool {
        self.registration.lifecycle.lock().detached_keepalive
    }

    pub(crate) fn finish(&self) {
        self.registration.finish();
    }
}

impl fmt::Debug for ResourceLoadLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResourceLoadLease")
            .field("id", &self.registration.id)
            .field("registry_id", &self.registry_id())
            .field("kind", &self.kind())
            .field("disposition", &self.disposition())
            .field("cancelled", &self.is_cancelled())
            .field("detached_keepalive", &self.is_detached_keepalive())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_fetch::FetchConfig;

    struct TestResourceLoadRegistry {
        registry: ResourceLoadRegistry,
        request_client_owner: crate::network::ResourceRequestClientOwner,
    }

    impl std::ops::Deref for TestResourceLoadRegistry {
        type Target = ResourceLoadRegistry;

        fn deref(&self) -> &Self::Target {
            &self.registry
        }
    }

    fn registry() -> TestResourceLoadRegistry {
        TestResourceLoadRegistry {
            registry: ResourceLoadRegistry::new(
                RendererResourceTaskRunner::from_current_tokio()
                    .expect("resource-load registry test must own a Tokio runtime"),
            ),
            request_client_owner: ResourceRequestClient::new(&FetchConfig::default())
                .expect("test resource loader"),
        }
    }

    fn lease(
        registry: &TestResourceLoadRegistry,
        disposition: ResourceLoadDisposition,
        cancel_handle: FetchCancelHandle,
    ) -> ResourceLoadLease {
        registry
            .register(
                ResourceLoadKind::Fetch,
                disposition,
                registry.request_client_owner.handle(),
                Some(cancel_handle),
            )
            .expect("active registry should accept loads")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_and_transport_completion_share_one_network_terminal() {
        use crate::types::{ScriptNetworkOutputItem, SubresourceRequestInitiatorType};

        let registry = registry();
        let output = crate::network::ResourceNetworkOutput::default();
        let load = lease(
            &registry,
            ResourceLoadDisposition::Document,
            FetchCancelHandle::new(),
        );
        let document_url = url::Url::parse("https://child.test/document").unwrap();
        let request =
            moli_fetch::Request::get(document_url.join("script.js").unwrap().as_str()).unwrap();
        let handle = load
            .begin_network_request(
                output.clone(),
                Some("child-frame".into()),
                document_url.clone(),
                &request,
                SubresourceResourceType::Script,
                SubresourceRequestInitiatorType::Parser,
            )
            .unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let completion_load = load.clone();
        let completion_barrier = barrier.clone();
        let completion = tokio::spawn(async move {
            completion_barrier.wait().await;
            completion_load.finish_network(Err("transport failed".into()), None);
            completion_load.finish();
        });
        barrier.wait().await;
        registry.cancel_document_loads();
        completion.await.unwrap();
        load.finish_network(Err("late cancellation".into()), None);
        drop(load);
        let facts: Vec<_> = output.take().into_items().collect();
        let [
            ScriptNetworkOutputItem::SubresourceRequestStarted(start),
            ScriptNetworkOutputItem::SubresourceBodyFinished(end),
        ] = facts.as_slice()
        else {
            panic!("a canceled request must start once and finish once: {facts:?}");
        };
        assert_eq!(start.handle(), handle);
        assert_eq!(end.handle(), handle);
        assert_eq!(start.document_url(), &document_url);
        assert_eq!(start.frame_id(), Some("child-frame"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claimed_network_terminal_reaches_document_output_before_retirement_closes_it() {
        use crate::{
            network::interception_output::{InterceptionOutput, ResourceInterceptionContext},
            page_task_queue::{
                RendererOwnerWakeSender, RendererPageNetworkingSource,
                RendererResourceCompletionSender,
            },
            runtime::{
                RendererDocumentLifecycleIdentity, RendererDocumentToken, RendererFrameToken,
                RendererLifecycleEpoch, RendererOutputItem, RendererOutputStreamIdentity,
                RendererPageToken, RendererProtocolObservation, RendererTurnOutputJournal,
            },
            types::{
                ScriptNetworkOutputItem, SubresourceBodyFinishedResult,
                SubresourceRequestInitiatorType,
            },
        };

        for operation in ["success", "failure", "cancel"] {
            let registry = registry();
            let page_id = crate::PageId::new_for_testing(7);
            let source_document = RendererDocumentLifecycleIdentity {
                frame: RendererFrameToken { page_id },
                document: RendererDocumentToken::new_for_testing(page_id, 1),
                epoch: RendererLifecycleEpoch(1),
            };
            let journal = RendererTurnOutputJournal::new(
                RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
            );
            let (wake_tx, _wake_rx) = tokio::sync::mpsc::unbounded_channel();
            let queue = RendererPageNetworkingSource::new_owner_attached(
                Default::default(),
                RendererOwnerWakeSender::new(wake_tx, RendererPageToken::new_for_testing(page_id)),
            );
            let port = InterceptionOutput::new(
                journal.clone(),
                RendererResourceCompletionSender::for_page_resource_test(
                    queue.sender(),
                    source_document.document,
                ),
                Default::default(),
            );
            let mut output = crate::network::ResourceNetworkOutput::default();
            output.set_protocol(Some(ResourceInterceptionContext::Document {
                source_document,
                output: port.clone(),
            }));
            let load = registry
                .register(
                    ResourceLoadKind::Script,
                    ResourceLoadDisposition::Document,
                    registry.request_client_owner.handle(),
                    None,
                )
                .unwrap();
            let url = url::Url::parse("https://child.test/script.js").unwrap();
            let handle = load
                .begin_network_request(
                    output,
                    Some("child-frame".into()),
                    url.clone(),
                    &moli_fetch::Request::get(url.as_str()).unwrap(),
                    SubresourceResourceType::Script,
                    SubresourceRequestInitiatorType::Parser,
                )
                .unwrap();
            let (claimed_tx, claimed_rx) = std::sync::mpsc::channel();
            let (resume_tx, resume_rx) = std::sync::mpsc::channel();
            load.registration
                .lifecycle
                .lock()
                .network
                .as_mut()
                .unwrap()
                .before_finish_for_test(move || {
                    claimed_tx.send(()).unwrap();
                    resume_rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                });
            let completing = load.clone();
            let completion = std::thread::spawn(move || {
                if operation == "cancel" {
                    completing.cancel();
                } else {
                    let response = moli_fetch::Response::from_head_and_text_body(
                        moli_fetch::ResponseHead {
                            final_url: url,
                            status: 200,
                            status_text: None,
                            headers: Vec::new(),
                            request_cookie_report: None,
                            request_include_credentials: false,
                            cookie_set_reports: Vec::new(),
                            redirected: false,
                            redirect_chain: Vec::new(),
                            from_cache: false,
                            cache_state: Default::default(),
                            preload_state: Default::default(),
                            network_metadata: Default::default(),
                        },
                        "source".into(),
                    );
                    completing.finish_network(
                        if operation == "success" {
                            Ok(&response)
                        } else {
                            Err("transport failed".into())
                        },
                        None,
                    );
                    completing.finish();
                }
            });
            claimed_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();

            // Force retirement into any gap left after the terminal was claimed.
            // If publication retains the lifecycle lock, retirement instead runs
            // concurrently and must wait for that publication to finish.
            let publication_is_protected = load.registration.lifecycle.try_lock().is_none();
            let retiring = registry.registry.clone();
            let closing = port.clone();
            let retire = move || {
                retiring.begin_detach();
                closing.close();
            };
            let retirement = if publication_is_protected {
                Some(std::thread::spawn(retire))
            } else {
                retire();
                None
            };
            resume_tx.send(()).unwrap();
            completion.join().unwrap();
            if let Some(retirement) = retirement {
                retirement.join().unwrap();
            }
            assert!(port.is_closed());
            load.cancel();
            load.finish_network(Err("late result".into()), None);
            let publication = journal
                .settle()
                .expect("Document output must retain the request");
            let mut starts = 0;
            let mut terminals = 0;
            for record in publication.records() {
                let RendererOutputItem::Observation(RendererProtocolObservation::Network {
                    source_document: source,
                    item,
                }) = record.item()
                else {
                    panic!("unexpected Document output: {record:?}");
                };
                assert_eq!(*source, source_document);
                match item {
                    ScriptNetworkOutputItem::SubresourceRequestStarted(start) => {
                        assert_eq!(start.handle(), handle);
                        assert_eq!(start.frame_id(), Some("child-frame"));
                        starts += 1;
                    }
                    ScriptNetworkOutputItem::SubresourceResponseStarted(response) => {
                        assert_eq!(response.handle(), handle);
                    }
                    ScriptNetworkOutputItem::SubresourceBodyFinished(body) => {
                        assert_eq!(body.handle(), handle);
                        assert_eq!(
                            matches!(body.result(), SubresourceBodyFinishedResult::Ready(_)),
                            operation == "success"
                        );
                        terminals += 1;
                    }
                    other => panic!("unexpected Network fact: {other:?}"),
                }
            }
            assert_eq!(starts, 1, "{operation}");
            assert_eq!(
                terminals, 1,
                "a claimed {operation} terminal must enter Document output before close"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn navigation_adoption_preserves_buffered_start_and_future_terminal() {
        use crate::types::{ScriptNetworkOutputItem, SubresourceRequestInitiatorType};

        let navigation = registry();
        let document = ResourceLoadRegistry::new(navigation.task_runner());
        let buffered = crate::network::ResourceNetworkOutput::default();
        let committed = crate::network::ResourceNetworkOutput::default();
        let load = lease(
            &navigation,
            ResourceLoadDisposition::Ordinary,
            FetchCancelHandle::new(),
        );
        let url = url::Url::parse("https://page.test/script.js").unwrap();
        let handle = load
            .begin_network_request(
                buffered.clone(),
                None,
                url.clone(),
                &moli_fetch::Request::get(url.as_str()).unwrap(),
                SubresourceResourceType::Script,
                SubresourceRequestInitiatorType::Parser,
            )
            .unwrap();
        navigation.transfer_existing_loads_to(&document);
        buffered.adopt_into(committed.clone());
        // Destroying the navigation group must leave the adopted load alive.
        navigation.begin_detach();
        assert!(!load.is_cancelled());
        assert_eq!(load.registry_id(), document.id());
        load.finish_network(Err("response failed".into()), None);
        load.finish();
        drop(load);
        assert!(buffered.take().is_empty());
        let facts: Vec<_> = committed.take().into_items().collect();
        let [
            ScriptNetworkOutputItem::SubresourceRequestStarted(start),
            ScriptNetworkOutputItem::SubresourceBodyFinished(end),
        ] = facts.as_slice()
        else {
            panic!("commit must preserve one ordered request lifecycle: {facts:?}");
        };
        assert_eq!(start.handle(), handle);
        assert_eq!(end.handle(), handle);
    }

    fn keepalive_load(
        registry: &ResourceLoadRegistry,
        client: &crate::network::ResourceRequestClientOwner,
        bytes: usize,
    ) -> Option<ResourceLoadLease> {
        registry.register(
            ResourceLoadKind::Fetch,
            ResourceLoadDisposition::Keepalive { body_bytes: bytes },
            client.handle(),
            None,
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn keepalive_quota_tracks_logical_requests_across_clones_and_cancel() {
        let registry = registry();
        let first = keepalive_load(&registry, &registry.request_client_owner, 65535).unwrap();
        let alias = first.clone();
        let second = keepalive_load(&registry, &registry.request_client_owner, 1).unwrap();
        assert!(keepalive_load(&registry, &registry.request_client_owner, 1).is_none());
        second.finish();
        assert!(keepalive_load(&registry, &registry.request_client_owner, 2).is_none());
        let third = keepalive_load(&registry, &registry.request_client_owner, 1).unwrap();
        first.finish();
        alias.finish();
        assert!(keepalive_load(&registry, &registry.request_client_owner, 65536).is_none());
        let fourth = keepalive_load(&registry, &registry.request_client_owner, 65535).unwrap();
        third.cancel();
        third.finish();
        assert!(keepalive_load(&registry, &registry.request_client_owner, 2).is_none());
        let last = keepalive_load(&registry, &registry.request_client_owner, 1).unwrap();
        fourth.finish();
        drop(last);
        assert!(keepalive_load(&registry, &registry.request_client_owner, 65536).is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn keepalive_quota_isolates_fetch_groups_sharing_a_browser_client() {
        let registry = registry();
        let other = ResourceLoadRegistry::new(registry.task_runner());
        let _first = keepalive_load(&registry, &registry.request_client_owner, 65536).unwrap();
        assert!(keepalive_load(&registry, &registry.request_client_owner, 1).is_none());
        let _other = keepalive_load(&other, &registry.request_client_owner, 65536).unwrap();
        assert!(keepalive_load(&other, &registry.request_client_owner, 1).is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn keepalive_quota_survives_document_authority_transfer() {
        let registry = registry();
        let replacement = ResourceLoadRegistry::new(registry.task_runner());
        let first = keepalive_load(&registry, &registry.request_client_owner, 65536).unwrap();
        assert_eq!(registry.transfer_existing_loads_to(&replacement), 1);
        assert!(keepalive_load(&replacement, &registry.request_client_owner, 1).is_none());
        first.finish();
        assert!(keepalive_load(&replacement, &registry.request_client_owner, 65536).is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn detached_keepalive_reports_share_the_outgoing_fetch_group_quota() {
        let registry = registry();
        let first = keepalive_load(&registry, &registry.request_client_owner, 65536).unwrap();
        registry.begin_detach();
        assert!(
            registry
                .register_detached_keepalive(
                    ResourceLoadKind::CspReport,
                    1,
                    registry.request_client_owner.handle(),
                    None
                )
                .is_none()
        );
        first.finish();
        let report = registry
            .register_detached_keepalive(
                ResourceLoadKind::CspReport,
                65536,
                registry.request_client_owner.handle(),
                None,
            )
            .unwrap();
        assert!(report.is_detached_keepalive());
        report.finish();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn keepalive_quota_admission_is_atomic_across_network_threads() {
        let registry = registry();
        let barrier = std::sync::Barrier::new(33);
        let accepted = std::sync::atomic::AtomicUsize::new(0);
        let mut admitted = 0;
        let mut extra = None;
        std::thread::scope(|scope| {
            for _ in 0..32 {
                let loads = &registry.registry;
                let client = registry.request_client_owner.handle();
                let barrier = &barrier;
                let accepted = &accepted;
                scope.spawn(move || {
                    let load = loads.register(
                        ResourceLoadKind::Fetch,
                        ResourceLoadDisposition::Keepalive { body_bytes: 4096 },
                        client,
                        None,
                    );
                    if load.is_some() {
                        accepted.fetch_add(1, Ordering::AcqRel);
                    }
                    barrier.wait();
                    barrier.wait();
                    drop(load);
                });
            }
            barrier.wait();
            admitted = accepted.load(Ordering::Acquire);
            extra = keepalive_load(&registry, &registry.request_client_owner, 1);
            barrier.wait();
        });
        assert_eq!(admitted, 16);
        assert!(extra.is_none());
        assert!(keepalive_load(&registry, &registry.request_client_owner, 65536).is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn authentication_budget_follows_lease_clones_but_not_other_requests() {
        let registry = registry();
        let first = lease(
            &registry,
            ResourceLoadDisposition::Ordinary,
            FetchCancelHandle::new(),
        );
        let same_request = first.clone();
        let other_request = lease(
            &registry,
            ResourceLoadDisposition::Ordinary,
            FetchCancelHandle::new(),
        );
        for attempt in 0..31 {
            let current = if attempt % 2 == 0 {
                &first
            } else {
                &same_request
            };
            assert!(current.try_restart_with_auth());
        }
        assert!(!same_request.try_restart_with_auth());
        for _ in 0..256 {
            assert!(!first.try_restart_with_auth());
        }
        assert!(other_request.try_restart_with_auth());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn modulepreload_consumer_handoff_preserves_retirement_cancellation() {
        for retirement_stage in 0..3 {
            let registry = registry();
            let lease = lease(
                &registry,
                ResourceLoadDisposition::Ordinary,
                FetchCancelHandle::new(),
            );
            let first_cancelled = Arc::new(AtomicU64::new(0));
            lease.attach_consumer_cancel({
                let first_cancelled = first_cancelled.clone();
                move || {
                    first_cancelled.fetch_add(1, Ordering::AcqRel);
                }
            });
            if retirement_stage == 0 {
                registry.begin_detach();
            }
            lease.release_consumer_cancel();
            if retirement_stage == 1 {
                registry.begin_detach();
            }
            let next_cancelled = Arc::new(AtomicU64::new(0));
            lease.attach_consumer_cancel({
                let next_cancelled = next_cancelled.clone();
                move || {
                    next_cancelled.fetch_add(1, Ordering::AcqRel);
                }
            });
            if retirement_stage == 2 {
                registry.begin_detach();
            }
            assert!(lease.is_cancelled());
            assert_eq!(
                first_cancelled.load(Ordering::Acquire),
                u64::from(retirement_stage == 0)
            );
            assert_eq!(next_cancelled.load(Ordering::Acquire), 1);
            assert_eq!(registry.diagnostics().active_ordinary_load_count, 0);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_retirement_cancels_ordinary_loads() {
        let registry = registry();
        let cancel_handle = FetchCancelHandle::new();
        let lease = lease(
            &registry,
            ResourceLoadDisposition::Ordinary,
            cancel_handle.clone(),
        );

        assert_eq!(
            registry.begin_detach(),
            ResourceLoadRetirement {
                ordinary_load_count: 1,
                keepalive_load_count: 0,
            }
        );
        assert!(cancel_handle.is_cancelled());
        assert!(lease.is_cancelled());
        assert!(
            registry
                .register(
                    ResourceLoadKind::Fetch,
                    ResourceLoadDisposition::Ordinary,
                    lease.request_client(),
                    None,
                )
                .is_none()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_open_transfers_existing_loads_without_rebinding_request_state() {
        let source = registry();
        let replacement = ResourceLoadRegistry::new(source.task_runner());
        let ordinary_cancel = FetchCancelHandle::new();
        let keepalive_cancel = FetchCancelHandle::new();
        let ordinary = lease(
            &source,
            ResourceLoadDisposition::Ordinary,
            ordinary_cancel.clone(),
        );
        let keepalive = lease(
            &source,
            ResourceLoadDisposition::Keepalive { body_bytes: 0 },
            keepalive_cancel.clone(),
        );
        let document_cancel = FetchCancelHandle::new();
        let document = lease(
            &source,
            ResourceLoadDisposition::Document,
            document_cancel.clone(),
        );
        assert_eq!(source.cancel_document_loads(), 1);
        assert!(document.is_cancelled());
        assert!(document_cancel.is_cancelled());
        assert!(
            !ordinary_cancel.is_cancelled(),
            "Window-owned requests survive document.open()"
        );
        assert!(!keepalive_cancel.is_cancelled());
        let source_registry_id = source.id();
        let replacement_registry_id = replacement.id();

        assert_eq!(source.transfer_existing_loads_to(&replacement), 2);
        assert_eq!(ordinary.registry_id(), replacement_registry_id);
        assert_eq!(keepalive.registry_id(), replacement_registry_id);
        assert_ne!(source_registry_id, replacement_registry_id);
        assert!(!ordinary_cancel.is_cancelled());
        assert!(!keepalive_cancel.is_cancelled());
        assert!(!keepalive.is_detached_keepalive());
        assert_eq!(
            replacement.diagnostics(),
            ResourceLoadRegistryDiagnostics {
                registry_id: replacement_registry_id,
                active_ordinary_load_count: 1,
                active_keepalive_load_count: 1,
                detached: false,
            }
        );
        assert_eq!(
            source.begin_detach(),
            ResourceLoadRetirement::default(),
            "the superseded source registry must already be sealed and empty"
        );

        assert_eq!(
            replacement.begin_detach(),
            ResourceLoadRetirement {
                ordinary_load_count: 1,
                keepalive_load_count: 1,
            }
        );
        assert!(ordinary_cancel.is_cancelled());
        assert!(!keepalive_cancel.is_cancelled());
        assert!(keepalive.is_detached_keepalive());
        keepalive.finish();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn keepalive_transfers_without_retaining_context_registry() {
        let registry = registry();
        let cancel_handle = FetchCancelHandle::new();
        let lease = lease(
            &registry,
            ResourceLoadDisposition::Keepalive { body_bytes: 65536 },
            cancel_handle.clone(),
        );
        let runtime = lease.request_client().browser_resource_runtime();

        assert_eq!(
            registry.begin_detach(),
            ResourceLoadRetirement {
                ordinary_load_count: 0,
                keepalive_load_count: 1,
            }
        );
        assert!(!cancel_handle.is_cancelled());
        assert!(lease.is_detached_keepalive());
        assert_eq!(
            runtime.detached_keepalive_diagnostics().active_load_count,
            1
        );
        let weak_registry = Arc::downgrade(&registry.inner);
        drop(registry);
        assert!(weak_registry.upgrade().is_none());
        lease.finish();
        assert_eq!(
            runtime.detached_keepalive_diagnostics().active_load_count,
            0
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn explicit_abort_still_cancels_detached_keepalive() {
        let registry = registry();
        let cancel_handle = FetchCancelHandle::new();
        let lease = lease(
            &registry,
            ResourceLoadDisposition::Keepalive { body_bytes: 0 },
            cancel_handle.clone(),
        );
        registry.begin_detach();

        lease.cancel();

        assert!(cancel_handle.is_cancelled());
        assert_eq!(
            lease
                .request_client()
                .browser_resource_runtime()
                .detached_keepalive_diagnostics()
                .active_load_count,
            0
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn late_transport_handle_attaches_to_detached_keepalive() {
        let registry = registry();
        let initial_cancel = FetchCancelHandle::new();
        let lease = lease(
            &registry,
            ResourceLoadDisposition::Keepalive { body_bytes: 0 },
            initial_cancel,
        );
        let runtime = lease.request_client().browser_resource_runtime();
        registry.begin_detach();

        let continued_cancel = FetchCancelHandle::new();
        lease.attach_cancel_handle(continued_cancel.clone());

        assert!(!continued_cancel.is_cancelled());
        assert_eq!(
            runtime.detached_keepalive_diagnostics().active_load_count,
            1
        );
        lease.finish();
        assert_eq!(
            runtime.detached_keepalive_diagnostics().active_load_count,
            0
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn transport_handle_attached_after_abort_is_cancelled_immediately() {
        let registry = registry();
        let initial_cancel = FetchCancelHandle::new();
        let lease = lease(&registry, ResourceLoadDisposition::Ordinary, initial_cancel);
        registry.begin_detach();

        let late_cancel = FetchCancelHandle::new();
        lease.attach_cancel_handle(late_cancel.clone());

        assert!(late_cancel.is_cancelled());
    }
}
