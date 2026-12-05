use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use crate::types::{
    SubresourcePolicyContext, SubresourceRequestInitiatorType, SubresourceResourceType,
};
use anyhow::{Result, anyhow};
use moli_cookie_jar::BrowserCookieFacadeContext;
use moli_fetch::Request;
use parking_lot::{Mutex, RwLock};

use crate::network::loads::{
    ResourceLoadDisposition, ResourceLoadKind, ResourceLoadLease, ResourceLoadRegistry,
    ResourceLoadRegistryDiagnostics,
};
use crate::network::{
    RendererResourceTaskRunner, ResourceRequestClient, navigation::DocumentFetchContextSeed,
};

use super::DocumentFetchContext;

static NEXT_DOCUMENT_RESOURCE_LOADER_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DocumentResourceLoaderIdentity(u64);

impl DocumentResourceLoaderIdentity {
    pub(crate) fn value(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentResourceLoaderState {
    Active,
    Detaching,
    Detached,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentResourceLoaderDiagnostics {
    pub loader_id: u64,
    pub browser_resource_runtime_id: u64,
    pub state: &'static str,
    pub document_url: String,
    pub base_url: String,
    pub origin: String,
    pub active_ordinary_load_count: usize,
    pub active_keepalive_load_count: usize,
}

pub(crate) struct DocumentResourceLoaderAuthority {
    allows_local_files: bool,
    id: u64,
    lifecycle: Mutex<DocumentResourceLoaderLifecycle>,
    loads: ResourceLoadRegistry,
    preloads: crate::network::preloads::DocumentPreloads,
    owns_preloads: AtomicBool,
    response_link_sender: Mutex<Option<Arc<dyn DocumentResponseLinkDispatcher>>>,
    client_security_policy: Arc<RwLock<SubresourcePolicyContext>>,
}

// Keep the transport authority independent of the Page queue's concrete
// resident types, including the request clients those residents may contain.
trait DocumentResponseLinkDispatcher: Send + Sync {
    fn dispatch(&self, links: crate::response_links::SubresourceResponseLinks);
}

impl DocumentResponseLinkDispatcher for crate::page_task_queue::RendererResourceCompletionSender {
    fn dispatch(&self, links: crate::response_links::SubresourceResponseLinks) {
        let _ = self.send_async_subresource_event(
            crate::types::AsyncSubresourceFetchEvent::ResponseLinks(Box::new(links)),
        );
    }
}

#[derive(Clone)]
pub(crate) struct DocumentResponseLinkObserver(Arc<dyn DocumentResponseLinkObserverTarget>);

struct WeakDocumentResponseLinkObserver(Weak<DocumentResourceLoaderAuthority>);

trait DocumentResponseLinkObserverTarget: Send + Sync {
    fn observe(
        &self,
        request: &crate::response_links::ResponseLinkRequestMetadata,
        head: moli_fetch::ResponseHead,
        body_prefix: Vec<u8>,
        source: crate::response_links::ResponseLinkResponseSource,
    );
}

impl DocumentResponseLinkObserver {
    fn new(authority: &Arc<DocumentResourceLoaderAuthority>) -> Self {
        Self(Arc::new(WeakDocumentResponseLinkObserver(Arc::downgrade(
            authority,
        ))))
    }

    pub(crate) fn observe(
        &self,
        request: &crate::response_links::ResponseLinkRequestMetadata,
        head: moli_fetch::ResponseHead,
        body_prefix: Vec<u8>,
        source: crate::response_links::ResponseLinkResponseSource,
    ) {
        self.0.observe(request, head, body_prefix, source);
    }
}

impl DocumentResponseLinkObserverTarget for WeakDocumentResponseLinkObserver {
    fn observe(
        &self,
        request: &crate::response_links::ResponseLinkRequestMetadata,
        head: moli_fetch::ResponseHead,
        body_prefix: Vec<u8>,
        source: crate::response_links::ResponseLinkResponseSource,
    ) {
        let Some(authority) = self.0.upgrade() else {
            return;
        };
        let context = {
            let lifecycle = authority.lifecycle.lock();
            if lifecycle.state != DocumentResourceLoaderState::Active {
                return;
            }
            lifecycle.context.clone()
        };
        let Some(sender) = authority.response_link_sender.lock().clone() else {
            return;
        };
        let event = crate::response_links::SubresourceResponseLinks {
            owner: context.owner(),
            loader: DocumentResourceLoaderIdentity(authority.id),
            request_origin: request
                .origin
                .clone()
                .unwrap_or_else(|| context.request_origin()),
            request_mode: request.mode,
            credentials_mode: request.credentials,
            head,
            body_prefix,
            source,
        };
        sender.dispatch(event);
    }
}

struct DocumentResourceLoaderLifecycle {
    state: DocumentResourceLoaderState,
    context: DocumentFetchContext,
    network_output: crate::network::ResourceNetworkOutput,
    frame_id: Option<String>,
}

impl DocumentResourceLoaderAuthority {
    pub(crate) fn allows_local_files(&self) -> bool {
        self.allows_local_files && self.accepts_ordinary_loads()
    }

    fn state(&self) -> DocumentResourceLoaderState {
        self.lifecycle.lock().state
    }

    pub(crate) fn accepts_ordinary_loads(&self) -> bool {
        self.state() == DocumentResourceLoaderState::Active
    }

    pub(crate) fn fetch_context(&self) -> DocumentFetchContext {
        self.lifecycle.lock().context.clone()
    }

    /// Request admission fixes identity and output independently of Fetch policy.
    /// It may run before the resource task is first polled.
    pub(in crate::network) fn begin_resource_load(
        &self,
        client: &ResourceRequestClient,
        request: &Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
    ) -> Result<ResourceLoadLease> {
        let load = resource_load
            .or_else(|| {
                self.register_load(
                    client,
                    resource_type.into(),
                    ResourceLoadDisposition::Ordinary,
                    None,
                )
            })
            .ok_or_else(|| anyhow!("net::ERR_ABORTED"))?;
        let (output, frame_id, document_url) = {
            let lifecycle = self.lifecycle.lock();
            (
                lifecycle.network_output.clone(),
                lifecycle.frame_id.clone(),
                lifecycle.context.document_url().clone(),
            )
        };
        load.begin_network_request(
            output,
            frame_id,
            document_url,
            request,
            resource_type,
            request_initiator_type,
        )
        .ok_or_else(|| anyhow!("net::ERR_ABORTED"))?;
        Ok(load)
    }

    pub(crate) fn task_runner(&self) -> RendererResourceTaskRunner {
        self.loads.task_runner()
    }

    pub(crate) fn register_load(
        &self,
        request_client: &ResourceRequestClient,
        kind: ResourceLoadKind,
        disposition: ResourceLoadDisposition,
        cancel_handle: Option<moli_fetch::FetchCancelHandle>,
    ) -> Option<ResourceLoadLease> {
        if !self.accepts_ordinary_loads() {
            return None;
        }
        self.loads.register(
            kind,
            disposition,
            request_client.frozen_request_client(),
            cancel_handle,
        )
    }
}

impl Drop for DocumentResourceLoaderAuthority {
    fn drop(&mut self) {
        // Registry retirement is normally explicit at the owner-transition
        // boundary. This final guard covers construction failures and runtime
        // teardown paths that drop the authority before publishing it.
        self.loads.begin_detach();
        if self.owns_preloads.load(Ordering::Acquire) {
            self.preloads.retire();
        }
    }
}

/// Resource loading authority for one exact committed Document.
///
/// Clones share the authority/lifecycle and are safe to retain in asynchronous
/// work. Replacing the transport backend preserves that same authority; a new
/// Document must instead call [`Self::fork_for_document`].
#[derive(Clone)]
pub struct DocumentResourceLoader {
    request_client: ResourceRequestClient,
    creation_url: Arc<url::Url>,
    authority: Arc<DocumentResourceLoaderAuthority>,
    csp_reports: Arc<crate::content_security_policy::ContentSecurityPolicyReports>,
    navigation_timing: Option<crate::network::navigation::NavigationTiming>,
    unload_timings: super::unload_timing::DocumentUnloadTimings,
}

/// Inputs that exist before the initial committed Document owner is known.
///
/// This is deliberately not a resource authority: it cannot register loads,
/// carry lifecycle state, or escape as a `DocumentResourceLoader`. The
/// bootstrap path consumes it only after constructing the exact Document
/// owner, at which point [`Self::commit`] creates an already-active authority.
#[derive(Clone)]
pub(crate) struct DocumentResourceLoaderBootstrap {
    request_client: ResourceRequestClient,
    task_runner: RendererResourceTaskRunner,
    navigation_timing: Option<crate::network::navigation::NavigationTiming>,
    previous_document_unload: Option<super::DocumentUnloadTiming>,
}

impl DocumentResourceLoaderBootstrap {
    pub(crate) fn new(
        mut request_client: ResourceRequestClient,
        task_runner: RendererResourceTaskRunner,
    ) -> Self {
        Self {
            navigation_timing: request_client.take_navigation_timing_seed(),
            previous_document_unload: request_client.take_previous_document_unload_seed(),
            request_client,
            task_runner,
        }
    }

    pub(crate) fn commit(self, context: DocumentFetchContext) -> DocumentResourceLoader {
        let mut loader =
            DocumentResourceLoader::new(self.request_client, self.task_runner, context);
        loader.navigation_timing = self.navigation_timing;
        loader.set_previous_document_unload_timing(self.previous_document_unload);
        loader
    }

    pub(crate) fn author_styles_disabled(&self) -> bool {
        self.request_client.author_styles_disabled()
    }

    pub(crate) fn page_network_policy(&self) -> crate::network::PageNetworkPolicy {
        self.request_client.page_network_policy().clone()
    }
}

/// Exact backend source selected when a new Document commits.
///
/// Network navigations must transfer their attempt-local seed. Synthetic
/// Documents such as initial `about:blank` and `srcdoc` must instead name the
/// already-authorized creator Document explicitly. Keeping these variants
/// separate prevents a missing navigation seed from silently falling back to
/// whichever Document happens to be ambient at commit time.
#[derive(Clone)]
pub(crate) enum DocumentResourceAuthoritySource {
    Navigation(DocumentFetchContextSeed),
    Inherited(DocumentResourceLoader),
}

impl DocumentResourceLoader {
    pub(crate) fn service_worker_context(
        &self,
        browser_context_runtime: crate::runtime::RendererBrowserContextRuntime,
        client_id: crate::service_worker_runtime::ServiceWorkerClientId,
    ) -> crate::network::ResourceServiceWorkerContext {
        crate::network::ResourceServiceWorkerContext {
            browser_context_runtime,
            client_id,
            document_url: self.fetch_context().document_url().clone(),
            destination: None,
        }
    }

    pub(crate) fn bind_resource_output(
        &self,
        mut network_output: crate::network::ResourceNetworkOutput,
        interception: Option<crate::network::interception_output::ResourceInterceptionContext>,
        frame_id: Option<String>,
    ) {
        network_output.set_protocol(interception);
        let mut lifecycle = self.authority.lifecycle.lock();
        lifecycle.network_output = network_output;
        lifecycle.frame_id = frame_id;
    }

    pub(crate) fn bind_interception_context(
        &self,
        interception: Option<crate::network::interception_output::ResourceInterceptionContext>,
        frame_id: Option<String>,
    ) {
        let mut lifecycle = self.authority.lifecycle.lock();
        lifecycle.network_output.set_protocol(interception);
        lifecycle.frame_id = frame_id;
    }

    pub(crate) fn network_output(&self) -> crate::network::ResourceNetworkOutput {
        self.authority.lifecycle.lock().network_output.clone()
    }

    pub(crate) fn identity(&self) -> DocumentResourceLoaderIdentity {
        DocumentResourceLoaderIdentity(self.authority.id)
    }

    pub(crate) fn new(
        request_client: ResourceRequestClient,
        task_runner: RendererResourceTaskRunner,
        context: DocumentFetchContext,
    ) -> Self {
        let allows_local_files = request_client.commits_file_document(context.document_url());
        Self::new_with_preloads(
            request_client,
            task_runner,
            context,
            Default::default(),
            allows_local_files,
        )
    }

    fn new_with_preloads(
        mut request_client: ResourceRequestClient,
        task_runner: RendererResourceTaskRunner,
        context: DocumentFetchContext,
        preloads: crate::network::preloads::DocumentPreloads,
        allows_local_files: bool,
    ) -> Self {
        if request_client.browser_site_context().is_none() {
            let browser_site_context = BrowserCookieFacadeContext::default()
                .with_site_for_cookies_url(context.document_url())
                .with_top_frame_origin_url(context.document_url());
            request_client = request_client.with_browser_site_context(browser_site_context);
        }
        let allows_local_files = allows_local_files
            && !request_client.local_file_policy().blocks_host_file_access()
            && (!context.has_sandboxed_origin() || request_client.web_security_disabled());
        let loads = ResourceLoadRegistry::new(task_runner);
        // The Fetch client origin is independent of a script's referrer/base
        // URL, including cross-origin dependencies and inherited/sandboxed Documents.
        let request_client = request_client
            .with_script_request_origin(moli_url::WebOrigin::from_ascii_serialization(
                context.origin(),
            ))
            .with_document_preloads(preloads.clone())
            .with_new_document_cache_scope();
        let creation_url = Arc::new(context.document_url().clone());
        let client_security_policy = Arc::new(RwLock::new(SubresourcePolicyContext::default()));
        let authority = Arc::new(DocumentResourceLoaderAuthority {
            id: NEXT_DOCUMENT_RESOURCE_LOADER_ID
                .fetch_add(1, Ordering::Relaxed)
                .saturating_add(1),
            lifecycle: Mutex::new(DocumentResourceLoaderLifecycle {
                state: DocumentResourceLoaderState::Active,
                context,
                network_output: Default::default(),
                frame_id: None,
            }),
            loads,
            preloads,
            owns_preloads: AtomicBool::new(true),
            allows_local_files,
            response_link_sender: Mutex::new(None),
            client_security_policy: client_security_policy.clone(),
        });
        Self {
            request_client: request_client
                .with_document_authority(&authority)
                .with_document_response_links(DocumentResponseLinkObserver::new(&authority))
                .with_document_client_policy(client_security_policy),
            creation_url,
            csp_reports: Default::default(),
            navigation_timing: None,
            unload_timings: Default::default(),
            authority,
        }
    }

    fn from_navigation_seed(
        context: DocumentFetchContext,
        seed: DocumentFetchContextSeed,
        preloads: crate::network::preloads::DocumentPreloads,
    ) -> Self {
        let mut request_client = ResourceRequestClient::for_committed_navigation(&seed);
        let allows_local_files = request_client.commits_file_document(context.document_url());
        if let Some(browser_site_context) = seed.shared_browser_site_context() {
            request_client = request_client.with_shared_browser_site_context(browser_site_context);
        }
        let mut loader = Self::new_with_preloads(
            request_client,
            seed.resource_task_runner(),
            context,
            preloads,
            allows_local_files,
        );
        loader.navigation_timing = Some(seed.navigation_timing());
        loader
    }

    pub(crate) fn for_committed_document(
        context: DocumentFetchContext,
        source: DocumentResourceAuthoritySource,
    ) -> Self {
        Self::for_committed_document_with_preloads(context, source, None)
    }

    fn for_committed_document_with_preloads(
        context: DocumentFetchContext,
        source: DocumentResourceAuthoritySource,
        preloads: Option<crate::network::preloads::DocumentPreloads>,
    ) -> Self {
        match source {
            DocumentResourceAuthoritySource::Navigation(seed) => {
                assert_eq!(
                    seed.final_url(),
                    context.document_url(),
                    "committed Document context must match its navigation seed final URL"
                );
                Self::from_navigation_seed(context, seed, preloads.unwrap_or_default())
            }
            DocumentResourceAuthoritySource::Inherited(loader) => {
                loader.fork_for_document_with_preloads(context, preloads.unwrap_or_default())
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn fork_for_document(&self, context: DocumentFetchContext) -> Self {
        self.fork_for_document_with_preloads(context, Default::default())
    }

    fn fork_for_document_with_preloads(
        &self,
        context: DocumentFetchContext,
        preloads: crate::network::preloads::DocumentPreloads,
    ) -> Self {
        let url = context.document_url();
        // Only synthetic Documents that inherit a creator's environment,
        // including a replacement by document.open(), inherit file access.
        let inherits_files = self.authority.allows_local_files()
            && (moli_url::is_about_blank(url)
                || moli_url::is_about_srcdoc(url)
                || url == self.fetch_context().document_url());
        Self::new_with_preloads(
            self.request_client.clone(),
            self.task_runner(),
            context,
            preloads,
            inherits_files,
        )
    }

    pub(crate) fn navigation_timing(&self) -> Option<crate::network::navigation::NavigationTiming> {
        self.navigation_timing.clone()
    }

    pub(crate) fn record_document_unload_timing(&self, timing: super::DocumentUnloadTiming) {
        self.unload_timings.record(timing);
    }

    pub(crate) fn document_unload_timing(&self) -> Option<super::DocumentUnloadTiming> {
        self.unload_timings.own()
    }

    pub(crate) fn set_previous_document_unload_timing(
        &self,
        timing: Option<super::DocumentUnloadTiming>,
    ) {
        self.unload_timings.set_previous(timing);
    }

    pub(crate) fn previous_document_unload_timing(&self) -> Option<super::DocumentUnloadTiming> {
        self.unload_timings.previous()
    }

    pub(crate) fn navigation_time_origin(&self) -> Option<f64> {
        self.navigation_timing
            .as_ref()
            .map(|timing| timing.time_origin())
    }

    pub(crate) fn for_document_open(
        context: DocumentFetchContext,
        source: DocumentResourceAuthoritySource,
        previous: &Self,
    ) -> Self {
        let mut replacement = Self::for_committed_document_with_preloads(
            context,
            source,
            Some(previous.authority.preloads.clone()),
        );
        // document.open() rotates Moli's load owner, but keeps the Document's
        // CSP. In-flight requests and new requests must share its report history.
        replacement.csp_reports = previous.csp_reports.clone();
        replacement.set_client_security_policy(previous.client_security_policy());
        replacement.creation_url = previous.creation_url.clone();
        replacement.navigation_timing = previous.navigation_timing.clone();
        // document.open() replaces the load owner, not the Document. Transfer
        // retirement authority along with its one-shot preload map.
        previous
            .authority
            .owns_preloads
            .store(false, Ordering::Release);
        replacement
    }

    pub(crate) fn content_security_policy_reports(
        &self,
    ) -> &crate::content_security_policy::ContentSecurityPolicyReports {
        &self.csp_reports
    }

    pub(crate) fn set_client_security_policy(&self, policy: SubresourcePolicyContext) {
        *self.authority.client_security_policy.write() = policy;
    }

    pub(crate) fn client_security_policy(&self) -> SubresourcePolicyContext {
        *self.authority.client_security_policy.read()
    }

    pub(crate) fn bind_response_link_sender(
        &self,
        sender: crate::page_task_queue::RendererResourceCompletionSender,
    ) {
        *self.authority.response_link_sender.lock() = Some(Arc::new(sender));
    }

    pub(crate) fn transfer_existing_loads_to(&self, replacement: &Self) -> usize {
        assert_eq!(
            self.state(),
            DocumentResourceLoaderState::Active,
            "only the active source Document can transfer existing loads"
        );
        assert_eq!(
            replacement.state(),
            DocumentResourceLoaderState::Active,
            "existing loads require an active replacement Document"
        );
        self.authority
            .loads
            .transfer_existing_loads_to(&replacement.authority.loads)
    }

    pub(crate) fn with_replacement_transport(&self, transport: ResourceRequestClient) -> Self {
        let mut request_client =
            ResourceRequestClient::from_browser_resource_runtime_with_page_network_policy(
                transport.browser_resource_runtime(),
                self.request_client.page_network_policy(),
            );
        if let Some(browser_site_context) = self.request_client.shared_browser_site_context() {
            request_client = request_client.with_shared_browser_site_context(browser_site_context);
        }
        request_client = request_client
            .with_script_request_origin(moli_url::WebOrigin::from_ascii_serialization(
                self.authority.lifecycle.lock().context.origin(),
            ))
            .with_document_preloads(self.authority.preloads.clone())
            .with_document_response_links(DocumentResponseLinkObserver::new(&self.authority))
            .with_document_client_policy(self.authority.client_security_policy.clone());
        Self {
            request_client: request_client.with_document_authority(&self.authority),
            authority: Arc::clone(&self.authority),
            creation_url: self.creation_url.clone(),
            csp_reports: self.csp_reports.clone(),
            navigation_timing: self.navigation_timing.clone(),
            unload_timings: self.unload_timings.clone(),
        }
    }

    pub(crate) fn begin_detach(&self) -> bool {
        let mut lifecycle = self.authority.lifecycle.lock();
        if lifecycle.state != DocumentResourceLoaderState::Active {
            return false;
        }
        lifecycle.state = DocumentResourceLoaderState::Detaching;
        drop(lifecycle);
        self.authority.loads.begin_detach();
        if self.authority.owns_preloads.load(Ordering::Acquire) {
            self.authority.preloads.retire();
        }
        true
    }

    pub(crate) fn finish_detach(&self) {
        let mut lifecycle = self.authority.lifecycle.lock();
        if matches!(
            lifecycle.state,
            DocumentResourceLoaderState::Active | DocumentResourceLoaderState::Detaching
        ) {
            lifecycle.state = DocumentResourceLoaderState::Detached;
        }
    }

    pub(crate) fn accepts_ordinary_loads(&self) -> bool {
        self.authority.accepts_ordinary_loads()
    }

    pub fn loader_id_for_diagnostics(&self) -> u64 {
        self.authority.id
    }

    pub(crate) fn shares_authority_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.authority, &other.authority)
    }

    pub(crate) fn request_client(&self) -> &ResourceRequestClient {
        &self.request_client
    }

    pub(crate) fn fetch_context(&self) -> DocumentFetchContext {
        self.authority.fetch_context()
    }

    /// The settings object's creation URL is unaffected by history changes,
    /// base URL changes, transport replacement, or document.open().
    pub(crate) fn creation_url(&self) -> &url::Url {
        &self.creation_url
    }

    /// Updates the URL inputs for later loads without changing this Document's
    /// origin, authority, or requests that already captured their settings.
    pub(crate) fn update_document_urls(&self, document_url: url::Url, base_url: url::Url) {
        let mut lifecycle = self.authority.lifecycle.lock();
        if lifecycle.state != DocumentResourceLoaderState::Active {
            return;
        }
        lifecycle.context = DocumentFetchContext::new(
            lifecycle.context.owner(),
            document_url,
            base_url,
            lifecycle.context.origin().to_owned(),
        );
    }

    #[cfg(test)]
    pub(crate) fn owner(&self) -> crate::native_bridge::WindowDocumentOwner {
        self.authority.lifecycle.lock().context.owner()
    }

    pub(crate) fn task_runner(&self) -> RendererResourceTaskRunner {
        self.authority.task_runner()
    }

    pub(crate) fn spawn_resource_task(
        &self,
        task: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.task_runner().spawn(task);
    }

    pub(crate) fn frozen_request_client(&self) -> ResourceRequestClient {
        self.request_client.frozen_request_client()
    }

    pub(crate) fn register_load(
        &self,
        kind: ResourceLoadKind,
        disposition: ResourceLoadDisposition,
        cancel_handle: Option<moli_fetch::FetchCancelHandle>,
    ) -> Option<ResourceLoadLease> {
        self.authority
            .register_load(&self.request_client, kind, disposition, cancel_handle)
    }

    pub(crate) fn begin_resource_load(
        &self,
        request: &Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
    ) -> Result<ResourceLoadLease> {
        self.authority.begin_resource_load(
            self.request_client(),
            request,
            resource_type,
            request_initiator_type,
            resource_load,
        )
    }

    pub(crate) fn cancel_document_loads(&self) -> usize {
        self.authority.loads.cancel_document_loads()
    }

    pub(crate) fn adopt_resource_loads(&self, loads: &ResourceLoadRegistry) {
        loads.transfer_existing_loads_to(&self.authority.loads);
    }

    /// Registers a keepalive whose completion is network-only by
    /// construction.
    ///
    /// A CSP report may be derived from a detached keepalive redirect. In that
    /// case the source Document authority is intentionally no longer in the
    /// live owner registry, but its captured request policy remains the only
    /// valid authority. The new report therefore transfers directly to the
    /// browser runtime instead of consulting the replacement Document.
    pub(crate) fn register_network_only_keepalive_load(
        &self,
        kind: ResourceLoadKind,
        body_bytes: usize,
        request_client: ResourceRequestClient,
        cancel_handle: Option<moli_fetch::FetchCancelHandle>,
    ) -> Option<ResourceLoadLease> {
        if let Some(load) = self.authority.loads.register(
            kind,
            ResourceLoadDisposition::Keepalive { body_bytes },
            request_client.clone(),
            cancel_handle.clone(),
        ) {
            return Some(load);
        }
        if matches!(
            self.state(),
            DocumentResourceLoaderState::Detaching | DocumentResourceLoaderState::Detached
        ) {
            self.authority.loads.register_detached_keepalive(
                kind,
                body_bytes,
                request_client,
                cancel_handle,
            )
        } else {
            None
        }
    }

    pub(crate) fn cancel_loads_of_kind(&self, kind: ResourceLoadKind) {
        self.authority.loads.cancel_loads_of_kind(kind);
    }

    pub(crate) fn load_diagnostics(&self) -> ResourceLoadRegistryDiagnostics {
        self.authority.loads.diagnostics()
    }

    pub fn state(&self) -> DocumentResourceLoaderState {
        self.authority.state()
    }

    pub fn diagnostics(&self) -> DocumentResourceLoaderDiagnostics {
        let lifecycle = self.authority.lifecycle.lock();
        let loads = self.load_diagnostics();
        DocumentResourceLoaderDiagnostics {
            loader_id: self.authority.id,
            browser_resource_runtime_id: self
                .request_client
                .resource_runtime_diagnostics()
                .runtime_id,
            state: state_name(lifecycle.state),
            document_url: lifecycle.context.document_url().to_string(),
            base_url: lifecycle.context.base_url().to_string(),
            origin: lifecycle.context.origin().to_owned(),
            active_ordinary_load_count: loads.active_ordinary_load_count,
            active_keepalive_load_count: loads.active_keepalive_load_count,
        }
    }
}

impl std::fmt::Debug for DocumentResourceLoader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DocumentResourceLoader")
            .field("diagnostics", &self.diagnostics())
            .finish()
    }
}

fn state_name(state: DocumentResourceLoaderState) -> &'static str {
    match state {
        DocumentResourceLoaderState::Active => "active",
        DocumentResourceLoaderState::Detaching => "detaching",
        DocumentResourceLoaderState::Detached => "detached",
    }
}
