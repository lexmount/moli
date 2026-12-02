use super::{
    ISOLATE_MEMORY_PRESSURE_SAMPLE_INTERVAL,
    inspector::{
        DocumentInspectorBinding, RendererInspectorIsolateBackend,
        RendererInspectorIsolateBackendHandle,
    },
    runtime_bindings::{
        PromiseRejectDispatchSlot, failed_access_check_callback, promise_reject_callback,
        promise_trace_hook,
    },
};
use crate::{
    context_bootstrap::ContextBootstrapAssets,
    devtools::target::{
        RendererDevToolsTargetShutdownRegistration, RendererDevToolsTargetShutdownRegistry,
    },
    document_runtime::DocumentRuntime,
    exception_reporting::v8_message_listener,
    module_runtime::{
        dynamic_import_callback, dynamic_import_with_phase_callback,
        initialize_import_meta_object_callback,
    },
    native_bridge::bindings::NativeBridgeBindings,
    native_bridge::{PageScriptHost, SharedPrebootstrappedChildDefaultContexts},
    page_task_queue::{
        PageRuntimeTaskSource, PageRuntimeWakeSender, PageTaskSender,
        RendererPageV8ForegroundTaskSender,
    },
    resource_owner::ResourceOwnerId,
    runtime::RendererPageContextCancelSender,
    script_streaming::{ClassicScriptStream, ClassicScriptStreamTask},
    v8_platform::{V8ForegroundTaskWake, V8PlatformIsolateRegistration},
};
use anyhow::{Result, anyhow};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const MODERATE_MEMORY_PRESSURE_INTERVAL: Duration = Duration::from_secs(17);
const MODERATE_MEMORY_PRESSURE_GROWTH_BYTES: usize = 7 * 1024 * 1024;

static DOCUMENT_ISOLATE_CREATED_COUNT: AtomicU64 = AtomicU64::new(0);
static DOCUMENT_ISOLATE_DESTROYED_COUNT: AtomicU64 = AtomicU64::new(0);
static DOCUMENT_ISOLATE_LIVE_COUNT: AtomicU64 = AtomicU64::new(0);
static DOCUMENT_ISOLATE_RESERVED_COUNT: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
#[path = "document_isolate_foreground_tests.rs"]
mod foreground_tests;

#[derive(Clone, Debug, Default)]
pub(crate) struct RendererDeferredContextHostReleaseQueue {
    inner: Rc<RendererDeferredContextHostReleaseQueueInner>,
}

struct RendererDeferredContextHostRelease {
    _host: Option<Rc<RefCell<PageScriptHost>>>,
    retained_v8_handle_state: Vec<Box<dyn std::any::Any>>,
}

impl std::fmt::Debug for RendererDeferredContextHostRelease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RendererDeferredContextHostRelease")
            .field(
                "retained_v8_handle_state_count",
                &self.retained_v8_handle_state.len(),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct RendererDeferredContextHostReleaseQueueInner {
    pending: RefCell<Vec<RendererDeferredContextHostRelease>>,
    pending_realm_closes: RefCell<Vec<super::WindowRealmRuntimeState>>,
    isolate_shutting_down: Cell<bool>,
}

impl RendererDeferredContextHostReleaseQueue {
    pub(super) fn defer_window_realm_close(&self, realm: super::WindowRealmRuntimeState) {
        if self.inner.isolate_shutting_down.get() {
            drop(realm);
            return;
        }
        self.inner.pending_realm_closes.borrow_mut().push(realm);
    }

    pub(crate) fn defer(
        &self,
        host: Rc<RefCell<PageScriptHost>>,
        retained_v8_handle_state: Vec<Box<dyn std::any::Any>>,
    ) {
        self.defer_release(RendererDeferredContextHostRelease {
            _host: Some(host),
            retained_v8_handle_state,
        });
    }

    pub(crate) fn defer_v8_handle_state(
        &self,
        retained_v8_handle_state: Vec<Box<dyn std::any::Any>>,
    ) {
        self.defer_release(RendererDeferredContextHostRelease {
            _host: None,
            retained_v8_handle_state,
        });
    }

    fn defer_release(&self, release: RendererDeferredContextHostRelease) {
        if self.inner.isolate_shutting_down.get() {
            drop(release);
            return;
        }
        self.inner.pending.borrow_mut().push(release);
    }

    fn drain_on_entered_isolate(&self, isolate: &mut v8::OwnedIsolate) {
        loop {
            let realms = std::mem::take(&mut *self.inner.pending_realm_closes.borrow_mut());
            let pending = std::mem::take(&mut *self.inner.pending.borrow_mut());
            if realms.is_empty() && pending.is_empty() {
                return;
            }
            for realm in realms {
                realm.close_in_entered_isolate(isolate);
            }
            drop(pending);
        }
    }

    fn begin_isolate_shutdown(&self, isolate: &mut v8::OwnedIsolate) {
        self.drain_on_entered_isolate(isolate);
        self.inner.isolate_shutting_down.set(true);
    }
}

pub(crate) fn renderer_document_isolate_accounting_diagnostics()
-> crate::runtime::RendererDocumentIsolateAccountingDiagnostics {
    crate::runtime::RendererDocumentIsolateAccountingDiagnostics {
        created: DOCUMENT_ISOLATE_CREATED_COUNT.load(Ordering::Relaxed),
        destroyed: DOCUMENT_ISOLATE_DESTROYED_COUNT.load(Ordering::Relaxed),
        live: DOCUMENT_ISOLATE_LIVE_COUNT.load(Ordering::Relaxed),
        reserved: DOCUMENT_ISOLATE_RESERVED_COUNT.load(Ordering::Relaxed),
    }
}

#[derive(Debug)]
pub(crate) struct RendererDocumentIsolateReservationAccounting;

impl RendererDocumentIsolateReservationAccounting {
    pub(crate) fn new() -> Self {
        DOCUMENT_ISOLATE_RESERVED_COUNT.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for RendererDocumentIsolateReservationAccounting {
    fn drop(&mut self) {
        let previous = DOCUMENT_ISOLATE_RESERVED_COUNT.fetch_sub(1, Ordering::Relaxed);
        debug_assert!(previous > 0, "document isolate reservation count underflow");
    }
}

struct RendererDocumentIsolateAccountingGuard;

impl RendererDocumentIsolateAccountingGuard {
    fn new() -> Self {
        DOCUMENT_ISOLATE_CREATED_COUNT.fetch_add(1, Ordering::Relaxed);
        DOCUMENT_ISOLATE_LIVE_COUNT.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for RendererDocumentIsolateAccountingGuard {
    fn drop(&mut self) {
        DOCUMENT_ISOLATE_DESTROYED_COUNT.fetch_add(1, Ordering::Relaxed);
        let previous = DOCUMENT_ISOLATE_LIVE_COUNT.fetch_sub(1, Ordering::Relaxed);
        debug_assert!(previous > 0, "document isolate live count underflow");
    }
}

pub(super) struct ScriptVmPageRealmBootstrap {
    pub(super) initialize_main_world: bool,
    pub(super) inherited_security_token: Option<v8::Global<v8::Value>>,
    pub(super) resource_owner_id: ResourceOwnerId,
    pub(super) promise_reject_dispatch: PromiseRejectDispatchSlot,
    pub(super) page_inspector: DocumentInspectorBinding,
    pub(super) renderer_document_isolate_teardown: RendererDocumentIsolateTeardown,
    pub(super) root_frame_id: Option<String>,
    pub(super) prebootstrapped_child_default_contexts: SharedPrebootstrappedChildDefaultContexts,
    pub(super) page_context_cancel_tx: RendererPageContextCancelSender,
    pub(super) post_domcontentloaded_page_task_tx: PageTaskSender,
    pub(super) page_runtime_wake_tx: PageRuntimeWakeSender,
    pub(super) storage_bucket_store: crate::context_bootstrap::SharedStorageBucketStore,
    pub(super) renderer_page_script_environment: Option<RendererPageScriptEnvironment>,
    pub(super) reuse_main_window_proxy: bool,
    // Partial bootstrap can drop before publication. Release bridge owners
    // before their native backing, and keep V8 alive until all of it
    // has been released.
    pub(super) context_host: Rc<RefCell<PageScriptHost>>,
    pub(super) document_runtime: Box<DocumentRuntime>,
    pub(super) renderer_document_isolate: RendererIsolateHandle,
}

pub(super) struct ScriptVmContextBootstrap {
    pub(super) runtime: super::WindowRealmRuntime,
}

impl std::ops::Deref for ScriptVmContextBootstrap {
    type Target = super::WindowRealmRuntimeState;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

pub(crate) struct RendererDocumentIsolateBootstrap {
    pub(crate) initial_document_environment: Option<super::ScriptVmInitialDocumentEnvironment>,
    pub(super) renderer_document_isolate: RendererIsolateHandle,
    pub(super) bridge_bindings: NativeBridgeBindings,
    pub(super) renderer_document_isolate_teardown: RendererDocumentIsolateTeardown,
    pub(super) page_inspector: DocumentInspectorBinding,
    pub(super) renderer_page_script_environment: Option<RendererPageScriptEnvironment>,
}

impl RendererDocumentIsolateBootstrap {
    #[cfg(feature = "devtools")]
    pub(crate) fn inspector_endpoint(
        &self,
        runtime: crate::render_runtime::RenderRuntimeHandle,
        token: crate::runtime::RendererPageToken,
    ) -> crate::runtime::RendererPageInspectorEndpoint {
        crate::runtime::RendererPageInspectorEndpoint::new(
            runtime,
            token,
            self.page_inspector.agent_token(),
            self.page_inspector.devtools_target(),
        )
    }

    pub(crate) fn renderer_devtools_agent_token(
        &self,
    ) -> crate::runtime::RendererDevToolsAgentToken {
        self.page_inspector.agent_token()
    }

    pub(crate) fn clone_renderer_document_isolate_handle_for_owner_retention(
        &self,
    ) -> RendererIsolateHandle {
        self.renderer_document_isolate.clone()
    }

    pub(crate) fn renderer_page_script_environment(&self) -> Option<RendererPageScriptEnvironment> {
        self.renderer_page_script_environment.clone()
    }

    pub(crate) fn inspector_isolate_backend_handle(&self) -> RendererInspectorIsolateBackendHandle {
        self.page_inspector.isolate_backend_handle()
    }

    pub(crate) fn with_renderer_page_script_environment(
        mut self,
        environment: RendererPageScriptEnvironment,
    ) -> Self {
        self.renderer_page_script_environment = Some(environment);
        self
    }

    pub(crate) fn with_page_inspector(mut self, page_inspector: DocumentInspectorBinding) -> Self {
        self.page_inspector = page_inspector;
        self
    }
}

#[derive(Clone)]
pub(crate) struct RendererPageScriptEnvironment {
    inner: Rc<RendererPageScriptEnvironmentInner>,
}

#[derive(Clone)]
pub(crate) struct WeakRendererPageScriptEnvironment(Weak<RendererPageScriptEnvironmentInner>);

struct RendererPageScriptEnvironmentInner {
    page_id: u64,
    renderer_document_isolate: RendererIsolateHandle,
    inspector_isolate_backend: RendererInspectorIsolateBackendHandle,
    page_runtime_task_source: PageRuntimeTaskSource,
    output_journal: crate::runtime::RendererTurnOutputJournal,
    global_proxy: OnceCell<v8::Global<v8::Object>>,
    auxiliary_allocator: OnceCell<crate::runtime::RendererAuxiliaryPageAllocator>,
    window_identity: crate::runtime::RendererPageWindowIdentity,
    opener: RefCell<Option<v8::Global<v8::Object>>>,
    document_host: RefCell<Weak<RefCell<PageScriptHost>>>,
    closed: Cell<bool>,
}

impl WeakRendererPageScriptEnvironment {
    pub(crate) fn upgrade(&self) -> Option<RendererPageScriptEnvironment> {
        self.0
            .upgrade()
            .map(|inner| RendererPageScriptEnvironment { inner })
    }
}

impl std::fmt::Debug for RendererPageScriptEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererPageScriptEnvironment")
            .field("page_id", &self.inner.page_id)
            .field(
                "isolate_identity_key",
                &self.inner.renderer_document_isolate.identity_key(),
            )
            .field(
                "runtime_task_source_identity_key",
                &self.inner.page_runtime_task_source.identity_key(),
            )
            .field("output_stream", &self.inner.output_journal.stream())
            .field("has_global_proxy", &self.inner.global_proxy.get().is_some())
            .finish()
    }
}

impl RendererPageScriptEnvironment {
    pub(crate) fn downgrade(&self) -> WeakRendererPageScriptEnvironment {
        WeakRendererPageScriptEnvironment(Rc::downgrade(&self.inner))
    }

    pub(crate) fn bootstrap_related_page_document_isolate_in_scope(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        source_bindings: &NativeBridgeBindings,
        sender: RendererPageV8ForegroundTaskSender,
    ) -> Result<RendererDocumentIsolateBootstrap> {
        let isolate_backend = self
            .inner
            .inspector_isolate_backend
            .new_page_handle(scope)?;
        self.inner
            .page_runtime_task_source
            .v8_foreground_task_sender()
            .ok_or_else(|| anyhow!("related Page creator has no foreground route"))?
            .isolate_membership()?
            .admit_related_page(sender)?;
        Ok(RendererDocumentIsolateBootstrap {
            initial_document_environment: None,
            renderer_document_isolate: self.inner.renderer_document_isolate.clone(),
            bridge_bindings: source_bindings.build_peer_in_scope(scope),
            renderer_document_isolate_teardown:
                RendererDocumentIsolateTeardown::owner_reserved_page(),
            page_inspector: DocumentInspectorBinding::new(isolate_backend),
            renderer_page_script_environment: None,
        })
    }

    pub(crate) fn new(
        page_id: u64,
        renderer_document_isolate: RendererIsolateHandle,
        inspector_isolate_backend: RendererInspectorIsolateBackendHandle,
        page_runtime_task_source: PageRuntimeTaskSource,
        output_journal: crate::runtime::RendererTurnOutputJournal,
        window_identity: crate::runtime::RendererPageWindowIdentity,
    ) -> Self {
        let registry = renderer_document_isolate.related_pages.clone();
        let environment = Self {
            inner: Rc::new(RendererPageScriptEnvironmentInner {
                page_id,
                renderer_document_isolate,
                inspector_isolate_backend,
                page_runtime_task_source,
                output_journal,
                global_proxy: OnceCell::new(),
                auxiliary_allocator: OnceCell::new(),
                window_identity,
                opener: RefCell::new(None),
                document_host: RefCell::new(Weak::new()),
                closed: Cell::new(false),
            }),
        };
        registry
            .borrow_mut()
            .insert(page_id, Rc::downgrade(&environment.inner));
        environment
    }

    pub(crate) fn bind_auxiliary_allocator(
        &self,
        allocator: crate::runtime::RendererAuxiliaryPageAllocator,
    ) {
        assert!(self.inner.auxiliary_allocator.set(allocator).is_ok());
    }

    pub(super) fn bind_document_host(&self, host: &Rc<RefCell<PageScriptHost>>) {
        *self.inner.document_host.borrow_mut() = Rc::downgrade(host);
    }

    pub(crate) fn enqueue_related_page_turn_completion(&self) {
        let host = self.inner.document_host.borrow().clone();
        self.inner
            .renderer_document_isolate
            .pending_page_turn_completions
            .borrow_mut()
            .insert(host.as_ptr() as usize, host);
    }

    pub(super) fn finish_related_page_turn_completions(&self) {
        let pending = std::mem::take(
            &mut *self
                .inner
                .renderer_document_isolate
                .pending_page_turn_completions
                .borrow_mut(),
        );
        for host in pending.into_values().filter_map(|host| host.upgrade()) {
            // Native callbacks already use this owner-thread host while V8 is
            // entered. Completion only publishes accepted facts and wakes the
            // Page's existing navigation continuation; it runs no Page tasks.
            unsafe { &*host.as_ptr() }.finish_related_page_turn_completion();
        }
    }

    pub(crate) fn auxiliary_allocator(
        &self,
    ) -> Option<crate::runtime::RendererAuxiliaryPageAllocator> {
        self.inner.auxiliary_allocator.get().cloned()
    }

    pub(crate) fn set_opener(&self, opener: Option<v8::Global<v8::Object>>) {
        *self.inner.opener.borrow_mut() = opener;
    }

    pub(crate) fn opener_in_scope<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.inner
            .opener
            .borrow()
            .as_ref()
            .map(|opener| v8::Local::new(scope, opener))
    }

    pub(crate) fn window_proxy_in_scope<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>> {
        self.with_main_window_proxy(|proxy| v8::Local::new(scope, proxy))
    }

    pub(crate) fn named_related_window(
        &self,
        name: &str,
        initiator: &crate::runtime::RendererBrowsingContextName,
    ) -> Option<Self> {
        let mut pages = self
            .inner
            .renderer_document_isolate
            .related_pages
            .borrow_mut();
        pages.retain(|_, page| page.strong_count() != 0);
        let matches = |inner: &RendererPageScriptEnvironmentInner| {
            let current_name = inner.window_identity.name();
            (!inner.closed.get()
                && inner
                    .window_identity
                    .auxiliary_window()
                    .is_none_or(|window| !window.is_closed())
                && current_name.is_related_to(initiator)
                && current_name.get() == name)
                .then_some(())
        };
        if matches(&self.inner).is_some() {
            return Some(self.clone());
        }
        pages
            .values()
            .filter_map(Weak::upgrade)
            .find_map(|inner| matches(&inner).map(|()| Self { inner }))
    }

    pub(crate) fn related_document_hosts(&self) -> Vec<Rc<RefCell<PageScriptHost>>> {
        self.inner
            .renderer_document_isolate
            .related_pages
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
            .filter_map(|page| page.document_host.borrow().upgrade())
            .collect()
    }

    pub(crate) fn window_identity(&self) -> &crate::runtime::RendererPageWindowIdentity {
        &self.inner.window_identity
    }

    pub(crate) fn page_id(&self) -> u64 {
        self.inner.page_id
    }

    pub(crate) fn close_browsing_context(&self) {
        self.inner.closed.set(true);
    }

    pub(crate) fn browsing_context_is_closed(&self) -> bool {
        self.inner.closed.get()
    }

    pub(crate) fn page_runtime_task_source(&self) -> PageRuntimeTaskSource {
        self.inner.page_runtime_task_source.clone()
    }

    pub(crate) fn output_journal(&self) -> crate::runtime::RendererTurnOutputJournal {
        self.inner.output_journal.clone()
    }

    pub(crate) fn clear_page_runtime_tasks(&self) {
        self.inner.page_runtime_task_source.clear();
    }

    pub(crate) fn retire_output_stream(&self) {
        self.inner
            .output_journal
            .retire(crate::runtime::RendererOutputStreamCloseReason::ResidenceRetired);
    }

    pub(crate) fn isolate_identity_key(&self) -> usize {
        self.inner.renderer_document_isolate.identity_key()
    }

    pub(crate) fn memory_pressure_deadline(&self) -> Instant {
        self.inner
            .renderer_document_isolate
            .inner
            .borrow()
            .memory_pressure
            .next_deadline()
    }

    pub(crate) fn capture_initial_document_environment(
        &self,
        environment: super::ScriptVmInitialDocumentEnvironment,
    ) -> super::ScriptVmCapturedDocumentEnvironment {
        super::ScriptVmCapturedDocumentEnvironment::new(
            environment,
            self.inner.renderer_document_isolate.clone(),
        )
    }

    pub(crate) fn bootstrap_replacement_document_isolate(
        &self,
    ) -> Result<RendererDocumentIsolateBootstrap> {
        let bridge_bindings = self
            .inner
            .renderer_document_isolate
            .build_bridge_bindings()?;
        let isolate_backend = self.inner.inspector_isolate_backend.clone();
        Ok(RendererDocumentIsolateBootstrap {
            initial_document_environment: None,
            renderer_document_isolate: self.inner.renderer_document_isolate.clone(),
            bridge_bindings,
            renderer_document_isolate_teardown:
                RendererDocumentIsolateTeardown::owner_reserved_page(),
            page_inspector: DocumentInspectorBinding::new(isolate_backend)
                .with_output_journal(self.output_journal()),
            renderer_page_script_environment: Some(self.clone()),
        })
    }

    pub(super) fn install_initial_main_window_proxy(
        &self,
        global_proxy: v8::Global<v8::Object>,
    ) -> Result<()> {
        self.inner
            .global_proxy
            .set(global_proxy)
            .map_err(|_| anyhow!("page script environment already retains its main WindowProxy"))
    }

    pub(super) fn has_main_window_proxy(&self) -> bool {
        self.inner.global_proxy.get().is_some()
    }

    pub(super) fn with_main_window_proxy<T>(
        &self,
        op: impl FnOnce(&v8::Global<v8::Object>) -> T,
    ) -> Result<T> {
        let global_proxy = self.inner.global_proxy.get().ok_or_else(|| {
            anyhow!("replacement context is missing its page-owned main WindowProxy")
        })?;
        Ok(op(global_proxy))
    }
}

pub(crate) struct ScriptVmDefaultWorldBootstrap {
    pub(super) main_world: super::main_world::MainWorld,
    pub(super) resource_owner_id: ResourceOwnerId,
    pub(super) promise_reject_dispatch: PromiseRejectDispatchSlot,
    pub(super) page_inspector: DocumentInspectorBinding,
    pub(super) renderer_document_isolate_teardown: RendererDocumentIsolateTeardown,
    pub(super) renderer_page_script_environment: Option<RendererPageScriptEnvironment>,
    pub(super) root_frame_id: Option<String>,
    pub(super) prebootstrapped_child_default_contexts: SharedPrebootstrappedChildDefaultContexts,
    pub(super) page_context_cancel_tx: RendererPageContextCancelSender,
    pub(super) post_domcontentloaded_page_task_tx: PageTaskSender,
    pub(super) page_runtime_wake_tx: PageRuntimeWakeSender,
    pub(super) storage_bucket_store: crate::context_bootstrap::SharedStorageBucketStore,
    // Partial bootstrap can drop before publication. Release bridge owners
    // before their native backing, and keep V8 alive until all of it
    // has been released.
    pub(super) context_host: Rc<RefCell<PageScriptHost>>,
    pub(super) document_runtime: Box<DocumentRuntime>,
    pub(super) renderer_document_isolate: RendererIsolateHandle,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RendererDocumentIsolateTeardown {
    unregister_platform_on_context_teardown: bool,
    #[cfg(test)]
    requires_deferred_lifo_drop: bool,
}

impl RendererDocumentIsolateTeardown {
    fn owner_reserved_page() -> Self {
        #[cfg(test)]
        {
            Self {
                unregister_platform_on_context_teardown: false,
                requires_deferred_lifo_drop: false,
            }
        }
        #[cfg(not(test))]
        {
            Self {
                unregister_platform_on_context_teardown: false,
            }
        }
    }

    #[cfg(test)]
    fn standalone_test() -> Self {
        Self {
            unregister_platform_on_context_teardown: true,
            requires_deferred_lifo_drop: true,
        }
    }

    pub(super) fn unregister_platform_on_context_teardown(
        self,
        renderer_document_isolate: &RendererIsolateHandle,
    ) {
        if self.unregister_platform_on_context_teardown {
            renderer_document_isolate.unregister_renderer_document_isolate_platform();
        }
    }

    pub(super) fn requires_deferred_lifo_script_vm_drop(self) -> bool {
        #[cfg(test)]
        {
            self.requires_deferred_lifo_drop
        }
        #[cfg(not(test))]
        {
            false
        }
    }
}

/// Shared renderer-isolate access reused by related pages and replacement
/// document executions.
#[derive(Clone)]
pub(crate) struct RendererIsolateHandle {
    inner: Rc<RefCell<RendererIsolateHolder>>,
    deferred_context_host_releases: RendererDeferredContextHostReleaseQueue,
    related_pages:
        Rc<RefCell<std::collections::BTreeMap<u64, Weak<RendererPageScriptEnvironmentInner>>>>,
    pending_page_turn_completions: Rc<RefCell<PendingRelatedPageTurnCompletions>>,
}

type PendingRelatedPageTurnCompletions =
    std::collections::BTreeMap<usize, Weak<RefCell<PageScriptHost>>>;

impl std::fmt::Debug for RendererIsolateHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererIsolateHandle")
            .finish_non_exhaustive()
    }
}

impl RendererIsolateHandle {
    pub(crate) fn deferred_context_host_release_queue(
        &self,
    ) -> RendererDeferredContextHostReleaseQueue {
        self.deferred_context_host_releases.clone()
    }

    #[cfg(test)]
    pub(crate) fn new_standalone_without_owner_reservation_for_test(
        v8_foreground_task_sender: RendererPageV8ForegroundTaskSender,
    ) -> Result<RendererDocumentIsolateBootstrap> {
        Self::new_with_foreground_wake(
            V8ForegroundTaskWake::page(v8_foreground_task_sender)?,
            RendererDocumentIsolateTeardown::standalone_test(),
            None,
        )
    }

    pub(crate) fn new_owner_reserved_page(
        v8_foreground_task_sender: RendererPageV8ForegroundTaskSender,
        devtools_target_shutdown_registry: &RendererDevToolsTargetShutdownRegistry,
        inspector_io_wake_tx: tokio::sync::mpsc::UnboundedSender<
            crate::devtools::ingress::io::RendererInspectorIoOwnerWake,
        >,
    ) -> Result<RendererDocumentIsolateBootstrap> {
        let bootstrap = Self::new_with_foreground_wake(
            V8ForegroundTaskWake::page(v8_foreground_task_sender)?,
            RendererDocumentIsolateTeardown::owner_reserved_page(),
            Some(devtools_target_shutdown_registry),
        )?;
        // Process-environment notifications belong to the isolate and retain
        // an owner wake after any one Page endpoint is closed.
        bootstrap
            .renderer_document_isolate
            .inspector_isolate_backend_handle()
            .devtools_target()
            .io_ref()
            .configure_owner_wake(inspector_io_wake_tx);
        Ok(bootstrap)
    }

    fn new_with_foreground_wake(
        foreground_wake: V8ForegroundTaskWake,
        renderer_document_isolate_teardown: RendererDocumentIsolateTeardown,
        devtools_target_shutdown_registry: Option<&RendererDevToolsTargetShutdownRegistry>,
    ) -> Result<RendererDocumentIsolateBootstrap> {
        let (renderer_document_isolate, bridge_bindings) = RendererIsolateHolder::new_holder(
            foreground_wake,
            devtools_target_shutdown_registry,
            v8::CreateParams::default(),
        )?;
        let deferred_context_host_releases = renderer_document_isolate
            .deferred_context_host_releases
            .clone();
        let renderer_document_isolate = Self {
            deferred_context_host_releases,
            inner: Rc::new(RefCell::new(renderer_document_isolate)),
            related_pages: Rc::new(RefCell::new(Default::default())),
            pending_page_turn_completions: Rc::new(RefCell::new(Default::default())),
        };
        let isolate_backend = renderer_document_isolate.inspector_isolate_backend_handle();
        let isolate_backend =
            renderer_document_isolate.with_entered_renderer_document_isolate(|isolate| {
                isolate_backend.new_page_handle(isolate)
            })?;
        Ok(RendererDocumentIsolateBootstrap {
            initial_document_environment: None,
            renderer_document_isolate,
            bridge_bindings,
            renderer_document_isolate_teardown,
            page_inspector: DocumentInspectorBinding::new(isolate_backend),
            renderer_page_script_environment: None,
        })
    }

    pub(crate) fn identity_key(&self) -> usize {
        Rc::as_ptr(&self.inner) as usize
    }

    pub(crate) fn inspector_isolate_backend_handle(&self) -> RendererInspectorIsolateBackendHandle {
        self.inner
            .borrow()
            .inspector_backend
            .as_ref()
            .expect("document isolate Inspector backend missing before ScriptVm drop")
            .handle()
    }

    fn build_bridge_bindings(&self) -> Result<NativeBridgeBindings> {
        let holder = self.inner.borrow();
        let isolate_ptr = unsafe { holder.isolate.as_raw_isolate_ptr() };
        Ok(NativeBridgeBindings::deferred(isolate_ptr))
    }

    pub(super) fn with_renderer_document_isolate_and_inspector_mut<T>(
        &self,
        op: impl FnOnce(&mut v8::OwnedIsolate, &mut RendererInspectorIsolateBackend) -> T,
    ) -> T {
        let mut holder = self.inner.borrow_mut();
        let RendererIsolateHolder {
            isolate,
            inspector_backend,
            ..
        } = &mut *holder;
        let inspector_backend = inspector_backend
            .as_mut()
            .expect("document isolate Inspector backend missing before ScriptVm drop");
        with_entered_owned_isolate(isolate, |isolate| {
            let result = op(isolate, inspector_backend);
            self.deferred_context_host_releases
                .drain_on_entered_isolate(isolate);
            result
        })
    }

    pub(super) fn with_entered_renderer_document_isolate_and_inspector_mut<T>(
        &self,
        op: impl FnOnce(&mut v8::OwnedIsolate, &mut RendererInspectorIsolateBackend) -> Result<T>,
    ) -> Result<T> {
        let mut holder = self.inner.borrow_mut();
        let RendererIsolateHolder {
            isolate,
            inspector_backend,
            ..
        } = &mut *holder;
        let inspector_backend = inspector_backend
            .as_mut()
            .ok_or_else(|| anyhow!("document isolate Inspector backend unavailable"))?;
        with_entered_owned_isolate(isolate, |isolate| {
            let result = op(isolate, inspector_backend);
            self.deferred_context_host_releases
                .drain_on_entered_isolate(isolate);
            result
        })
    }

    pub(super) fn admit_classic_script_streams(
        &self,
        streams: &mut Vec<std::sync::Weak<ClassicScriptStream>>,
    ) {
        let mut holder = self.inner.borrow_mut();
        let RendererIsolateHolder {
            isolate,
            script_streams,
            _platform_registration,
            ..
        } = &mut *holder;
        let Some(owner) = _platform_registration.work_notifier() else {
            streams.clear();
            return;
        };
        with_entered_owned_isolate(isolate, |isolate| {
            // The scanner queues candidates in document order so the first
            // parser blockers get available compiler slots ahead of later ones.
            streams.retain(|stream| {
                let Some(stream) = stream.upgrade() else {
                    return false;
                };
                if let Some(task) =
                    ClassicScriptStreamTask::try_start(isolate, &stream, owner.clone())
                {
                    script_streams.push(task);
                    false
                } else {
                    stream.can_start()
                }
            });
        });
    }

    pub(super) fn take_ready_classic_script_stream(
        &self,
        stream: &Arc<ClassicScriptStream>,
    ) -> Option<v8::script_compiler::StreamingScript> {
        let mut holder = self.inner.borrow_mut();
        let ready = holder
            .script_streams
            .iter()
            .enumerate()
            .find_map(|(index, task)| {
                if task.matches(stream) {
                    task.take_result().map(|result| (index, result))
                } else {
                    None
                }
            });
        // Fall back to synchronous compilation if V8 is still parsing. Its
        // result will be reclaimed when the worker next wakes the owner.
        stream.cancel();
        let (index, result) = ready?;
        holder.script_streams.swap_remove(index);
        Some(result)
    }

    pub(super) fn run_v8_foreground_task(&self, task: moli_v8_platform::V8ForegroundTask) -> bool {
        let mut holder = self.inner.borrow_mut();
        let RendererIsolateHolder {
            isolate,
            script_streams,
            ..
        } = &mut *holder;
        with_entered_owned_isolate(isolate, |isolate| {
            let ran = task.run();
            script_streams.retain(|task| !task.discard_if_abandoned());
            self.deferred_context_host_releases
                .drain_on_entered_isolate(isolate);
            ran
        })
    }

    pub(super) fn with_renderer_document_isolate_mut<T>(
        &self,
        op: impl FnOnce(&mut v8::OwnedIsolate) -> T,
    ) -> T {
        let mut holder = self.inner.borrow_mut();
        with_entered_owned_isolate(&mut holder.isolate, |isolate| {
            let result = op(isolate);
            self.deferred_context_host_releases
                .drain_on_entered_isolate(isolate);
            result
        })
    }

    pub(super) fn with_entered_renderer_document_isolate<T>(
        &self,
        op: impl FnOnce(&mut v8::OwnedIsolate) -> Result<T>,
    ) -> Result<T> {
        self.with_renderer_document_isolate_mut(op)
    }

    pub(super) fn maintain_memory_pressure(&self, now: Instant) -> Instant {
        let mut holder = self.inner.borrow_mut();
        let RendererIsolateHolder {
            isolate,
            memory_pressure,
            ..
        } = &mut *holder;
        with_entered_owned_isolate(isolate, |isolate| {
            if memory_pressure.sample_when_due(now, || isolate_memory_usage(isolate)) {
                isolate.memory_pressure_notification(v8::MemoryPressureLevel::Moderate);
            }
            self.deferred_context_host_releases
                .drain_on_entered_isolate(isolate);
        });
        memory_pressure.next_deadline()
    }

    pub(super) fn with_entered_renderer_document_isolate_and_bootstrap<T>(
        &self,
        op: impl FnOnce(&mut v8::OwnedIsolate, &IsolateBootstrapCache) -> Result<T>,
    ) -> Result<T> {
        let mut holder = self.inner.borrow_mut();
        let RendererIsolateHolder {
            isolate, bootstrap, ..
        } = &mut *holder;
        with_entered_owned_isolate(isolate, |isolate| {
            {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                bootstrap.initialize_if_needed(&mut scope.init())?;
            }
            let result = op(isolate, &*bootstrap);
            self.deferred_context_host_releases
                .drain_on_entered_isolate(isolate);
            result
        })
    }

    pub(super) fn unregister_renderer_document_isolate_platform(&self) {
        let mut holder = self.inner.borrow_mut();
        holder.unregister_platform();
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(super) fn renderer_document_isolate_inspector_default_context_registry_count(
        &self,
    ) -> usize {
        self.inner.borrow().inspector_backend.as_ref().map_or(
            0,
            RendererInspectorIsolateBackend::default_context_registry_count,
        )
    }
}

/// Maintenance state shared by all Pages that use this isolate.
struct IsolateMemoryPressure {
    baseline: usize,
    sample_deadline: Instant,
    notification_deadline: Instant,
}

impl IsolateMemoryPressure {
    fn new(now: Instant, memory_usage: usize) -> Self {
        Self {
            baseline: memory_usage,
            sample_deadline: now + ISOLATE_MEMORY_PRESSURE_SAMPLE_INTERVAL,
            notification_deadline: now + MODERATE_MEMORY_PRESSURE_INTERVAL,
        }
    }

    fn next_deadline(&self) -> Instant {
        self.sample_deadline.min(self.notification_deadline)
    }

    fn sample_when_due(&mut self, now: Instant, sample: impl FnOnce() -> usize) -> bool {
        if now < self.next_deadline() {
            return false;
        }
        let memory_usage = sample();
        let notify = now >= self.notification_deadline
            || memory_usage.saturating_sub(self.baseline) > MODERATE_MEMORY_PRESSURE_GROWTH_BYTES;
        if notify {
            self.baseline = memory_usage;
            self.notification_deadline = now + MODERATE_MEMORY_PRESSURE_INTERVAL;
        } else {
            self.baseline = self.baseline.min(memory_usage);
        }
        self.sample_deadline = now + ISOLATE_MEMORY_PRESSURE_SAMPLE_INTERVAL;
        notify
    }
}

fn isolate_memory_usage(isolate: &mut v8::Isolate) -> usize {
    let stats = isolate.get_heap_statistics();
    stats
        .used_heap_size()
        .saturating_add(stats.external_memory())
}

/// Owns the renderer isolate and the resources retired with that isolate.
pub(super) struct RendererIsolateHolder {
    deferred_context_host_releases: RendererDeferredContextHostReleaseQueue,
    script_streams: Vec<ClassicScriptStreamTask>,
    // Unregister before destroying the Inspector backend so owner shutdown
    // never observes a target whose isolate has already been disposed.
    _devtools_target_shutdown_registration: Option<RendererDevToolsTargetShutdownRegistration>,
    // Inspector backend/session teardown touches V8 objects, so it must drop before the
    // isolate. `ScriptVm::drop` normally performs explicit context destruction;
    // this field order is the final safety net for partial construction paths.
    inspector_backend: Option<RendererInspectorIsolateBackend>,
    bootstrap: IsolateBootstrapCache,
    _platform_registration: V8PlatformIsolateRegistration,
    foreground_router: Option<crate::v8_platform::RendererIsolateForegroundTaskRouter>,
    isolate: v8::OwnedIsolate,
    memory_pressure: IsolateMemoryPressure,
    // Declared after the isolate so destroyed/live accounting changes only
    // after `OwnedIsolate::drop` has completed disposal.
    _accounting: RendererDocumentIsolateAccountingGuard,
}

impl RendererIsolateHolder {
    fn new_holder(
        foreground_wake: V8ForegroundTaskWake,
        devtools_target_shutdown_registry: Option<&RendererDevToolsTargetShutdownRegistry>,
        create_params: v8::CreateParams,
    ) -> Result<(Self, NativeBridgeBindings)> {
        let foreground_router = foreground_wake.page_router();
        let timing_enabled = moli_trace::cdp_nav_timing_enabled();
        let total_start = timing_enabled.then(std::time::Instant::now);

        let isolate_new_start = timing_enabled.then(std::time::Instant::now);
        // Window agents must not block their event loop with Atomics.wait().
        // Blink configures its main-thread isolates the same way; dedicated
        // workers keep V8's default and may use the blocking operation.
        let mut isolate = v8::Isolate::new(create_params.allow_atomics_wait(false));
        if timing_enabled {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "v8_isolate_new",
                elapsed_ms = isolate_new_start.unwrap().elapsed().as_secs_f64() * 1000.0,
                "v8::Isolate::new (cold, no snapshot)"
            );
        }

        // kExplicit: the owner loop manually checkpoints microtasks at
        // observable page/command boundaries.
        crate::context_bootstrap::install_agent_microtask_checkpoint_tasks(&mut isolate);
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 32);
        // V8 publishes ERROR messages for access-check exceptions before JavaScript gets a
        // chance to catch them. The script, callback, and promise owners already report values
        // that remain uncaught, so treating every ERROR-level listener message as uncaught
        // produces false process diagnostics for ordinary caught Web API exceptions.
        let non_exception_message_levels = v8::MessageErrorLevel::LOG
            | v8::MessageErrorLevel::DEBUG
            | v8::MessageErrorLevel::INFO
            | v8::MessageErrorLevel::WARNING;
        isolate.add_message_listener_with_error_level(
            v8_message_listener,
            non_exception_message_levels,
        );
        isolate.set_host_initialize_import_meta_object_callback(
            initialize_import_meta_object_callback,
        );
        isolate.set_host_import_module_dynamically_callback(dynamic_import_callback);
        isolate.set_host_import_module_with_phase_dynamically_callback(
            dynamic_import_with_phase_callback,
        );
        isolate.set_allow_wasm_code_generation_callback(
            super::security_policy::wasm_code_generation_check_callback,
        );
        isolate.set_modify_code_generation_from_strings_callback(
            super::security_policy::string_code_generation_check_callback,
        );
        if moli_trace::dom_binding_timing_enabled() {
            isolate.set_promise_hook(promise_trace_hook);
        }
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_failed_access_check_callback_function(failed_access_check_callback);

        let inspector_start = timing_enabled.then(std::time::Instant::now);
        let inspector_backend = RendererInspectorIsolateBackend::new(&mut isolate)
            .with_shutdown_registry(devtools_target_shutdown_registry.cloned());
        let inspector_elapsed = inspector_start.map(|start| start.elapsed());
        let platform_registration = V8PlatformIsolateRegistration::register_with_foreground_drain(
            &mut isolate,
            foreground_wake.into_platform_wake(),
            inspector_backend
                .devtools_target()
                .io_ref()
                .environment_notifier(),
        );
        let isolate_ptr = unsafe { isolate.as_raw_isolate_ptr() };
        let isolate_bootstrap = IsolateBootstrapCache::default();
        let bridge_bindings = NativeBridgeBindings::deferred(isolate_ptr);

        let devtools_target_shutdown_registration = devtools_target_shutdown_registry
            .map(|registry| registry.register(inspector_backend.devtools_target()))
            .transpose()
            .map_err(|error| anyhow!(error))?;
        if timing_enabled {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "inspector_backend_new",
                elapsed_ms = inspector_elapsed.unwrap().as_secs_f64() * 1000.0,
                "RendererInspectorIsolateBackend::new"
            );
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "v8_isolate_init_total",
                elapsed_ms = total_start.unwrap().elapsed().as_secs_f64() * 1000.0,
                "V8 isolate initialization total (cold, no snapshot)"
            );
        }

        let memory_pressure =
            IsolateMemoryPressure::new(Instant::now(), isolate_memory_usage(&mut isolate));

        // `v8::Isolate::new` enters the isolate. Document isolates are owned
        // independently by PageVms and may be destroyed in any page order, so
        // no isolate may remain on V8's thread-local enter stack between
        // operations.
        unsafe {
            isolate.exit();
        }

        Ok((
            Self {
                deferred_context_host_releases: RendererDeferredContextHostReleaseQueue::default(),
                script_streams: Vec::new(),
                _devtools_target_shutdown_registration: devtools_target_shutdown_registration,
                inspector_backend: Some(inspector_backend),
                bootstrap: isolate_bootstrap,
                _platform_registration: platform_registration,
                foreground_router,
                isolate,
                memory_pressure,
                _accounting: RendererDocumentIsolateAccountingGuard::new(),
            },
            bridge_bindings,
        ))
    }

    fn unregister_platform(&mut self) {
        // Keep the isolate registered until streaming workers have published.
        // An allocator on a background thread may be waiting for an immediate
        // V8 collection task even after its stream input was cancelled.
        for task in &self.script_streams {
            task.cancel();
        }
        with_entered_owned_isolate(&mut self.isolate, |_| {
            if !self.script_streams.is_empty() {
                unsafe {
                    self._platform_registration
                        .drain_foreground_tasks_until(|| {
                            self.script_streams
                                .iter()
                                .all(ClassicScriptStreamTask::is_finished)
                        });
                }
                for task in self.script_streams.drain(..) {
                    drop(task.take_result());
                }
            }

            // Unregister also synchronously flushes the CPU profiler.
            self._platform_registration.unregister();
            if let Some(router) = &self.foreground_router {
                router.retire();
            }
        });
    }
}

impl Drop for RendererIsolateHolder {
    fn drop(&mut self) {
        self.unregister_platform();
        // Fields drop in declaration order after this method. Enter now so the
        // inspector and bootstrap globals are released in their owning
        // isolate, then the platform registration is canceled, and finally
        // `OwnedIsolate::drop` observes itself as current and disposes it.
        unsafe {
            self.isolate.enter();
        }
        self.deferred_context_host_releases
            .begin_isolate_shutdown(&mut self.isolate);
    }
}

struct EnteredIsolateGuard(*mut v8::OwnedIsolate);

impl Drop for EnteredIsolateGuard {
    fn drop(&mut self) {
        unsafe {
            super::inspector::finish_page_close_termination(&mut *self.0);
            (*self.0).exit();
        }
    }
}

fn with_entered_owned_isolate<T>(
    isolate: &mut v8::OwnedIsolate,
    op: impl FnOnce(&mut v8::OwnedIsolate) -> T,
) -> T {
    unsafe {
        isolate.enter();
    }
    let _guard = EnteredIsolateGuard(isolate);
    op(isolate)
}

#[derive(Default)]
pub(super) struct IsolateBootstrapCache {
    context_assets: Option<ContextBootstrapAssets>,
}

impl IsolateBootstrapCache {
    fn initialize_if_needed(&mut self, scope: &mut v8::PinScope<'_, '_, ()>) -> Result<()> {
        if self.context_assets.is_none() {
            self.context_assets = Some(ContextBootstrapAssets::build(scope)?);
        }
        Ok(())
    }

    pub(super) fn global_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::ObjectTemplate> {
        self.context_assets
            .as_ref()
            .expect("Context assets are initialized at realm entry")
            .global_template(scope)
    }

    pub(super) fn cross_origin_window_global_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::ObjectTemplate> {
        self.context_assets
            .as_ref()
            .expect("Context assets are initialized at realm entry")
            .cross_origin_window_global_template(scope)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use super::IsolateMemoryPressure;

    const MIB: usize = 1024 * 1024;

    #[test]
    fn isolate_memory_pressure_reaches_the_seventeen_second_deadline_between_samples() {
        let started = Instant::now();
        let at = |seconds| started + Duration::from_secs(seconds);
        let mut pressure = IsolateMemoryPressure::new(started, 20 * MIB);

        for seconds in [3, 6, 9, 12, 15] {
            assert_eq!(pressure.next_deadline(), at(seconds));
            assert!(!pressure.sample_when_due(at(seconds), || 20 * MIB));
        }
        assert_eq!(pressure.next_deadline(), at(17));
        assert!(pressure.sample_when_due(at(17), || 20 * MIB));
        assert_eq!(pressure.next_deadline(), at(20));
    }

    #[test]
    fn isolate_memory_pressure_accumulates_growth_and_restarts_the_fallback() {
        let started = Instant::now();
        let at = |seconds| started + Duration::from_secs(seconds);
        let mut pressure = IsolateMemoryPressure::new(started, 20 * MIB);

        assert!(!pressure.sample_when_due(at(3), || 24 * MIB));
        assert!(!pressure.sample_when_due(at(6), || 27 * MIB));
        assert!(pressure.sample_when_due(at(9), || 27 * MIB + 1));
        assert_eq!(pressure.notification_deadline, at(26));
        assert!(!pressure.sample_when_due(at(9), || panic!("isolate was already sampled")));

        assert!(!pressure.sample_when_due(at(12), || 18 * MIB));
        assert!(pressure.sample_when_due(at(15), || 26 * MIB));
        for seconds in [18, 21, 24, 27, 30] {
            assert_eq!(pressure.next_deadline(), at(seconds));
            assert!(!pressure.sample_when_due(at(seconds), || 26 * MIB));
        }
        assert_eq!(pressure.next_deadline(), at(32));
        assert!(pressure.sample_when_due(at(32), || 26 * MIB));
    }

    #[tokio::test]
    async fn isolate_teardown_cancels_unfinished_classic_script_stream() {
        use super::{
            ClassicScriptStream, ClassicScriptStreamTask, RendererIsolateHolder,
            V8ForegroundTaskWake, with_entered_owned_isolate,
        };

        crate::ensure_v8_for_test();
        let (wake, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let (mut holder, bindings) = RendererIsolateHolder::new_holder(
            V8ForegroundTaskWake::worker(wake),
            None,
            v8::CreateParams::default(),
        )
        .unwrap();
        let stream = ClassicScriptStream::try_new().unwrap();
        let owner = holder._platform_registration.work_notifier().unwrap();
        let task = with_entered_owned_isolate(&mut holder.isolate, |isolate| {
            ClassicScriptStreamTask::try_start(isolate, &stream, owner)
        })
        .unwrap();
        assert!(!task.is_finished(), "the response body is still open");
        holder.script_streams.push(task);
        drop(bindings);
        drop(holder);
        stream.finish();
        assert!(!stream.is_complete(0), "teardown cancelled the input");
    }

    struct ContextSlotDropCounter(Rc<Cell<usize>>);

    impl Drop for ContextSlotDropCounter {
        fn drop(&mut self) {
            self.0.set(self.0.get().saturating_add(1));
        }
    }

    struct ContextSlotDropProbe {
        dropped: Rc<Cell<usize>>,
        isolate_handle_was_live: Rc<Cell<usize>>,
        isolate_handle: v8::IsolateHandle,
    }

    impl Drop for ContextSlotDropProbe {
        fn drop(&mut self) {
            self.dropped.set(self.dropped.get().saturating_add(1));
            if self.isolate_handle.cancel_terminate_execution() {
                self.isolate_handle_was_live
                    .set(self.isolate_handle_was_live.get().saturating_add(1));
            }
        }
    }

    #[test]
    fn context_annex_weak_handles_are_safe_during_isolate_teardown() {
        crate::ensure_v8_for_test();

        const ISOLATE_COUNT: usize = 4;
        const CONTEXTS_PER_ISOLATE: usize = 32;
        let dropped_slots = Rc::new(Cell::new(0));
        let slots_dropped_with_live_isolate = Rc::new(Cell::new(0));

        for _ in 0..ISOLATE_COUNT {
            let mut isolate = v8::Isolate::new(Default::default());
            let isolate_handle = isolate.thread_safe_handle();
            let mut contexts = Vec::with_capacity(CONTEXTS_PER_ISOLATE);
            {
                let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
                let scope = &mut scope.init();
                for _ in 0..CONTEXTS_PER_ISOLATE {
                    let context = v8::Context::new(scope, Default::default());
                    let replaced = context.set_slot(Rc::new(ContextSlotDropProbe {
                        dropped: Rc::clone(&dropped_slots),
                        isolate_handle_was_live: Rc::clone(&slots_dropped_with_live_isolate),
                        isolate_handle: isolate_handle.clone(),
                    }));
                    assert!(replaced.is_none());
                    contexts.push(v8::Global::new(scope, context));
                }
            }

            // Leave ContextAnnex finalizers pending until OwnedIsolate teardown.
            drop(contexts);
            drop(isolate);
        }

        assert_eq!(dropped_slots.get(), ISOLATE_COUNT * CONTEXTS_PER_ISOLATE);
        assert_eq!(
            slots_dropped_with_live_isolate.get(),
            ISOLATE_COUNT * CONTEXTS_PER_ISOLATE,
            "context annex slots must drop while their weak V8 handles can still be reset"
        );
    }

    #[test]
    fn snapshot_creator_cleans_up_context_annex_before_creating_blob() {
        crate::ensure_v8_for_test();

        let dropped_slots = Rc::new(Cell::new(0));
        let mut snapshot_creator = v8::Isolate::snapshot_creator(None, None);
        {
            let scope = std::pin::pin!(v8::HandleScope::new(&mut snapshot_creator));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            let replaced =
                context.set_slot(Rc::new(ContextSlotDropCounter(Rc::clone(&dropped_slots))));
            assert!(replaced.is_none());
            scope.set_default_context(context);
        }

        let startup_data = snapshot_creator
            .create_blob(v8::FunctionCodeHandling::Clear)
            .expect("snapshot creator should produce a blob");
        assert!(!startup_data.is_empty());
        assert_eq!(dropped_slots.get(), 1);
    }
}
