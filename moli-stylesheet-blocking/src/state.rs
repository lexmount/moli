use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
    task::{Context, Poll, Waker},
};

use moli_css_parse::stylesheet_import_url_identity;
use moli_dom::NodeId;
use moli_owner_queue::OwnerTaskSource;
use url::Url;

use crate::discovery::{
    DocumentBlockingStylesheetSignature, DocumentOwnedBlockingStylesheet,
    DocumentOwnedStylesheetDiscoveryInput, StylesheetBlockingReadView,
    collect_document_owned_blocking_stylesheets,
    collect_document_owned_blocking_stylesheets_before, document_node_precedes,
};
use crate::fetcher::{
    StylesheetFetch, StylesheetFetchNetworkResult, StylesheetFetchOptions, StylesheetFetchTerminal,
    StylesheetFetcher, StylesheetResourceKey,
};
use crate::types::{
    StylesheetBlockingEntry, StylesheetBlockingOperation, StylesheetBlockingResource,
    StylesheetBlockingStatus, StylesheetCompletion, StylesheetCompletionPayload,
    StylesheetFetchCompletion, StylesheetFetchEntry, StylesheetFetchSignature,
    StylesheetFetchStatus, StylesheetImportCompletion, StylesheetImportFetch,
    StylesheetImportFetchRequests, StylesheetImportGraphFetchResult, StylesheetImportKey,
    StylesheetImportRequestGroup, StylesheetImportRequests, StylesheetImportRule,
    StylesheetImportRuleId, StylesheetImportTransfers,
};

#[derive(Default)]
pub struct StylesheetBlockingState {
    owner_fetches: HashMap<NodeId, StylesheetFetchEntry>,
    blocking_entries: HashMap<NodeId, StylesheetBlockingEntry>,
    url_fetches: HashMap<(u64, Url, StylesheetResourceKey, bool), CachedStylesheetFetch>,
    pending_import_transfers: HashMap<Arc<StylesheetImportKey>, Weak<StylesheetImportTransfers>>,
    completion_source: OwnerTaskSource<StylesheetCompletion>,
    ready_network_results: VecDeque<StylesheetFetchNetworkResult>,
    // The stylesheet queue is local to document processing, not the renderer
    // resource-completion queue. Embedders can hook this to wake their outer
    // owner loop when an async stylesheet fetch becomes ready.
    completion_wake: Option<Arc<dyn Fn() + Send + Sync + 'static>>,
    /// Optional outer-owner publication boundary.
    ///
    /// A bound renderer moves the concrete completion into its stable HTML
    /// Networking source. Standalone users keep the local completion source
    /// and optional wake above; the two transports are mutually exclusive for
    /// every operation because the selected publisher is captured at spawn.
    completion_publisher: Option<Arc<dyn Fn(StylesheetCompletion) + Send + Sync + 'static>>,
}

struct CachedStylesheetFetch {
    fetch: StylesheetFetch,
    unused_preload: bool,
}

fn deduplicate_import_urls(urls: &mut Vec<Url>) {
    let mut identities = HashSet::new();
    urls.retain(|url| identities.insert(stylesheet_import_url_identity(url)));
}

impl StylesheetBlockingState {
    pub fn discover_from_document<F>(
        &mut self,
        fetcher: &F,
        document: &(impl StylesheetBlockingReadView + ?Sized),
    ) where
        F: StylesheetFetcher,
    {
        let blockers = collect_document_owned_blocking_stylesheets(document);
        let document_url = document
            .final_url_clone()
            .expect("parsed native dom must retain a document url");
        self.discover_from_blockers(fetcher, &document_url, blockers.iter());
    }

    /// Admit script gates. The embedding runtime separately loads inputs that
    /// do not block scripts, retaining their ordinary Document-load lifetime.
    pub fn discover_from_inputs<'a, F>(
        &mut self,
        fetcher: &F,
        document_url: &Url,
        inputs: impl IntoIterator<Item = &'a DocumentOwnedStylesheetDiscoveryInput>,
    ) where
        F: StylesheetFetcher,
    {
        for input in inputs.into_iter().filter(|input| input.blocks_scripts()) {
            self.discover_input(
                fetcher,
                document_url,
                input.node_id(),
                input.signature().clone(),
                input.render_blocking(),
            );
        }
    }

    fn discover_from_blockers<'a, F>(
        &mut self,
        fetcher: &F,
        document_url: &Url,
        blockers: impl IntoIterator<Item = &'a DocumentOwnedBlockingStylesheet>,
    ) where
        F: StylesheetFetcher,
    {
        for blocker in blockers {
            self.discover_input(
                fetcher,
                document_url,
                blocker.node_id(),
                blocker.signature().clone(),
                blocker.render_blocking(),
            );
        }
    }

    fn discover_input<F>(
        &mut self,
        fetcher: &F,
        document_url: &Url,
        node_id: NodeId,
        signature: DocumentBlockingStylesheetSignature,
        render_blocking: bool,
    ) where
        F: StylesheetFetcher,
    {
        self.admit_stylesheet_operation(
            fetcher,
            document_url,
            node_id,
            signature,
            true,
            render_blocking,
        );
    }

    pub fn adopt_or_begin_style_imports<F: StylesheetFetcher>(
        &mut self,
        fetcher: &F,
        document_url: &Url,
        node_id: NodeId,
        mut urls: Vec<Url>,
        render_blocking: bool,
    ) -> StylesheetBlockingOperation {
        // The live graph reports each CSSOM rule. Keep the first URL for each
        // request identity, in the same order as parser discovery.
        deduplicate_import_urls(&mut urls);
        self.admit_stylesheet_operation(
            fetcher,
            document_url,
            node_id,
            DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { urls },
            false,
            render_blocking,
        )
    }

    fn admit_stylesheet_operation<F: StylesheetFetcher>(
        &mut self,
        fetcher: &F,
        document_url: &Url,
        node_id: NodeId,
        signature: DocumentBlockingStylesheetSignature,
        blocks_scripts: bool,
        render_blocking: bool,
    ) -> StylesheetBlockingOperation {
        if let Some(entry) = self.blocking_entries.get_mut(&node_id)
            && entry.operation.signature() == &signature
        {
            entry.blocks_scripts |= blocks_scripts;
            return entry.operation.clone();
        }

        let operation = StylesheetBlockingOperation::new(node_id, document_url.clone(), signature);
        let resource = match operation.signature() {
            DocumentBlockingStylesheetSignature::Link { url, options } => {
                StylesheetBlockingResource::Link(self.ensure_owner_fetch(
                    fetcher.clone(),
                    node_id,
                    document_url.clone(),
                    url.clone(),
                    options.clone(),
                ))
            }
            DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { urls } => {
                let (fetch, requests) =
                    self.begin_style_import_fetch(fetcher, &operation, urls, render_blocking);
                StylesheetBlockingResource::pending_style_imports(
                    fetch,
                    StylesheetImportFetchRequests {
                        original: Some(requests),
                        inserted: HashMap::new(),
                    },
                )
            }
        };
        self.blocking_entries.insert(
            node_id,
            StylesheetBlockingEntry {
                operation: operation.clone(),
                resource,
                blocks_scripts,
                render_blocking,
            },
        );
        operation
    }

    fn begin_style_import_fetch<F: StylesheetFetcher>(
        &mut self,
        fetcher: &F,
        operation: &StylesheetBlockingOperation,
        urls: &[Url],
        render_blocking: bool,
    ) -> (Arc<StylesheetImportFetch>, StylesheetImportRequests) {
        let key = Arc::new(StylesheetImportKey::new(
            fetcher.resource_cache_scope(),
            operation,
            urls,
        ));
        let pool = self
            .pending_import_transfers
            .entry(key.clone())
            .or_default();
        let transfers = pool.upgrade().unwrap_or_else(|| {
            let transfers = Arc::default();
            *pool = Arc::downgrade(&transfers);
            transfers
        });
        let requests = StylesheetImportRequests::with_transfers(transfers);
        let fetch = self.start_style_import_fetch(
            fetcher,
            operation,
            key,
            vec![StylesheetImportRequestGroup {
                rule: None,
                urls: urls.to_vec(),
                requests: Some(requests.clone()),
            }],
            render_blocking,
        );
        (fetch, requests)
    }

    /// Change which imports an in-progress owner waits for. Its parser
    /// signature and blocking eligibility belong to the original processing.
    pub fn rebind_style_imports<F: StylesheetFetcher>(
        &mut self,
        fetcher: &F,
        operation: &StylesheetBlockingOperation,
        previous_rules: &[StylesheetImportRuleId],
        rules: Vec<StylesheetImportRule>,
    ) -> bool {
        let node = operation.node_id();
        let Some(entry) = self.blocking_entries.get(&node) else {
            return false;
        };
        let StylesheetBlockingResource::StyleImports {
            fetch: previous,
            requests: Some(previous_requests),
            status: StylesheetBlockingStatus::Pending,
            ..
        } = &entry.resource
        else {
            return false;
        };
        if !entry.operation.ptr_eq(operation)
            || previous.key.resource_scope != fetcher.resource_cache_scope()
        {
            return false;
        }
        let mut previous_requests = previous_requests.clone();
        let previous_rules: HashSet<_> = previous_rules.iter().copied().collect();
        let mut original_urls = Vec::new();
        let mut requests = StylesheetImportFetchRequests::default();
        let mut groups = Vec::new();
        for StylesheetImportRule { id, url, .. } in rules {
            let existing = previous_requests.inserted.remove(&id);
            if existing.is_none()
                && previous_requests.original.is_some()
                && previous_rules.contains(&id)
            {
                original_urls.push(url);
                continue;
            }
            // A new rule owns a fresh request set, including all descendants
            // discovered in its response. A retained rule keeps its set.
            let imports = existing.unwrap_or_default();
            groups.push(StylesheetImportRequestGroup {
                rule: Some(id),
                urls: vec![url],
                requests: Some(imports.clone()),
            });
            requests.inserted.insert(id, imports);
        }
        if !original_urls.is_empty() {
            deduplicate_import_urls(&mut original_urls);
            let original = previous_requests
                .original
                .take()
                .expect("surviving original imports");
            groups.push(StylesheetImportRequestGroup {
                rule: None,
                urls: original_urls,
                requests: Some(original.clone()),
            });
            requests.original = Some(original);
        }
        // The previous revision can still finish its transfers and report
        // Network activity. Only the current revision can settle this owner.
        let fetch = self.start_style_import_fetch(
            fetcher,
            operation,
            previous.key.clone(),
            groups,
            entry.render_blocking,
        );
        self.blocking_entries
            .get_mut(&node)
            .expect("current import owner")
            .resource = StylesheetBlockingResource::pending_style_imports(fetch, requests);
        true
    }

    fn start_style_import_fetch<F: StylesheetFetcher>(
        &self,
        fetcher: &F,
        operation: &StylesheetBlockingOperation,
        key: Arc<StylesheetImportKey>,
        groups: Vec<StylesheetImportRequestGroup>,
        render_blocking: bool,
    ) -> Arc<StylesheetImportFetch> {
        let fetch = Arc::new(StylesheetImportFetch { key });
        let graph = fetcher.fetch_stylesheet_import_graph(
            operation.document_url().clone(),
            groups,
            render_blocking,
        );
        let operation = operation.clone();
        let completed_fetch = fetch.clone();
        let publish = self.stylesheet_completion_route(fetcher);
        fetcher.spawn_stylesheet_task(Box::pin(async move {
            publish(StylesheetCompletion::style_imports(
                StylesheetImportCompletion {
                    operation,
                    fetch: completed_fetch,
                    graph: graph.await,
                },
            ));
        }));
        fetch
    }

    fn stylesheet_completion_route<F: StylesheetFetcher>(
        &self,
        fetcher: &F,
    ) -> impl FnOnce(StylesheetCompletion) + Send + 'static + use<F> {
        let sender = self.completion_source.sender();
        let completion_wake = self.completion_wake.clone();
        let completion_publisher = self.completion_publisher.clone();
        let task_fetcher = fetcher.clone();
        move |completion| {
            let Some(completion) = task_fetcher.publish_completion(completion) else {
                return;
            };
            if let Some(publisher) = completion_publisher {
                publisher(completion);
                return;
            }
            let sent = sender.send(completion);
            if sent.is_ok()
                && let Some(wake) = completion_wake
            {
                wake();
            }
        }
    }

    pub fn discover_link_url<F>(
        &mut self,
        fetcher: &F,
        node_id: NodeId,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
    ) -> StylesheetFetch
    where
        F: StylesheetFetcher,
    {
        let fetch = self.ensure_owner_fetch(
            fetcher.clone(),
            node_id,
            document_url.clone(),
            url.clone(),
            options.clone(),
        );
        self.rebind_blocking_link(node_id, document_url, &url, &options, &fetch);
        fetch
    }

    /// Returns the fetch already discovered for this owner, or starts the
    /// owner's current link processing when discovery has not seen it yet.
    ///
    /// Parser blocking discovery and renderer link processing are two views of
    /// the same initial owner operation. A real reprocess first invalidates the
    /// owner entry and creates a new client operation, but a compatible
    /// document-scoped physical resource remains reusable.
    pub fn adopt_or_begin_link_load<F>(
        &mut self,
        fetcher: &F,
        node_id: NodeId,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
    ) -> StylesheetFetch
    where
        F: StylesheetFetcher,
    {
        let signature = StylesheetFetchSignature {
            url: url.clone(),
            options: options.clone(),
        };
        if let Some(entry) = self.owner_fetches.get(&node_id)
            && entry.fetch.resource_cache_scope() == fetcher.resource_cache_scope()
            && entry.signature == signature
        {
            return entry.fetch.clone();
        }
        let fetch = self.ensure_owner_fetch(
            fetcher.clone(),
            node_id,
            document_url.clone(),
            url.clone(),
            options.clone(),
        );
        self.rebind_blocking_link(node_id, document_url, &url, &options, &fetch);
        fetch
    }

    /// Starts or reuses a document-scoped stylesheet resource without binding
    /// it to a DOM owner.
    ///
    /// Speculative discovery is not a stylesheet client: it must not create a
    /// blocker or a load/error event. A later compatible owner adopts this
    /// exact resource through `adopt_or_begin_link_load`.
    pub fn preload_stylesheet<F>(
        &mut self,
        fetcher: &F,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
    ) -> StylesheetFetch
    where
        F: StylesheetFetcher,
    {
        self.ensure_resource(fetcher.clone(), document_url, url, options, true)
    }

    fn rebind_blocking_link(
        &mut self,
        node_id: NodeId,
        document_url: Url,
        url: &Url,
        options: &StylesheetFetchOptions,
        fetch: &StylesheetFetch,
    ) {
        let Some(entry) = self.blocking_entries.get_mut(&node_id) else {
            return;
        };
        let DocumentBlockingStylesheetSignature::Link {
            url: blocked_url,
            options: blocked_options,
        } = entry.operation.signature()
        else {
            return;
        };
        let StylesheetBlockingResource::Link(current_fetch) = &entry.resource else {
            return;
        };
        if blocked_url != url || blocked_options != options || current_fetch.ptr_eq(fetch) {
            return;
        }
        let signature = DocumentBlockingStylesheetSignature::Link {
            url: url.clone(),
            options: options.clone(),
        };
        entry.operation = StylesheetBlockingOperation::new(node_id, document_url, signature);
        entry.resource = StylesheetBlockingResource::Link(fetch.clone());
    }

    pub async fn wait_for_blockers_before<F>(
        &mut self,
        fetcher: &F,
        document: &(impl StylesheetBlockingReadView + ?Sized),
        target_node_id: NodeId,
    ) where
        F: StylesheetFetcher,
    {
        self.discover_from_document(fetcher, document);
        let blockers = collect_document_owned_blocking_stylesheets_before(document, target_node_id);
        loop {
            let _ = self.drain_ready_completions();
            if !self.blocks_on_blockers(blockers.iter()) {
                return;
            }
            if !self.completion_source.wait_for_arrival().await {
                return;
            }
        }
    }

    fn ensure_owner_fetch<F>(
        &mut self,
        fetcher: F,
        node_id: NodeId,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
    ) -> StylesheetFetch
    where
        F: StylesheetFetcher,
    {
        let signature = StylesheetFetchSignature {
            url: url.clone(),
            options: options.clone(),
        };
        if let Some(entry) = self.owner_fetches.get(&node_id)
            && entry.fetch.resource_cache_scope() == fetcher.resource_cache_scope()
            && entry.signature == signature
        {
            return entry.fetch.clone();
        }
        let fetch = self.ensure_resource(fetcher, document_url, url, options, false);
        self.owner_fetches.insert(
            node_id,
            StylesheetFetchEntry {
                signature,
                fetch: fetch.clone(),
            },
        );
        fetch
    }

    fn ensure_resource<F>(
        &mut self,
        fetcher: F,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
        preload: bool,
    ) -> StylesheetFetch
    where
        F: StylesheetFetcher,
    {
        let options = fetcher.prepare_stylesheet_fetch_options(options);
        let resource_cache_scope = fetcher.resource_cache_scope();
        let resource_key = options.resource_key(url.clone());
        let is_link_preload = fetcher.is_document_preload(&url);
        if let Some(cached) = self.url_fetches.get_mut(&(
            resource_cache_scope,
            document_url.clone(),
            resource_key.clone(),
            is_link_preload,
        )) {
            let terminal = cached.fetch.terminal();
            let failed_transfer = terminal.as_ref().is_some_and(|terminal| {
                matches!(
                    terminal.physical(),
                    crate::StylesheetPhysicalOutcome::NetworkError(_)
                )
            });
            if !failed_transfer
                && (!cached.fetch.transport_is_finished()
                    || cached.unused_preload
                    || fetcher.reuse_completed_stylesheets())
            {
                if !preload {
                    if options.render_blocking() && (terminal.is_none() || cached.unused_preload) {
                        cached.fetch.note_render_blocking_consumer();
                    }
                    cached.unused_preload = false;
                }
                return cached.fetch.clone();
            }
        }
        // Failed transfers can be retried. A completed response also needs a
        // new request when caching is disabled, after any preload was consumed.
        // Existing owners retain their terminal; concurrent new owners join
        // this newly pending transfer.
        let start_monotonic_millis = moli_time::monotonic_epoch_millis();
        let request_url = resource_key.request_url().clone();
        let poll_on_admission = !preload
            && request_url.scheme() == "data"
            && fetcher.should_poll_data_url_on_admission();
        let prepared =
            fetcher.prepare_stylesheet_resource(document_url.clone(), request_url, options.clone());
        let fetch = StylesheetFetch::new(
            resource_cache_scope,
            document_url.clone(),
            resource_key.request_url().clone(),
            options,
            start_monotonic_millis,
            fetcher.resource_timing_initiator_type(),
            prepared.render_blocking_timing,
        );
        let completion_fetch = fetch.clone();
        self.url_fetches.insert(
            (
                resource_cache_scope,
                document_url.clone(),
                resource_key,
                is_link_preload,
            ),
            CachedStylesheetFetch {
                fetch: fetch.clone(),
                unused_preload: preload,
            },
        );
        let mut response = match prepared.response {
            crate::fetcher::PreparedStylesheetResponse::Reused(terminal) => {
                fetch.mark_transport_finished();
                fetch.finish(terminal);
                return fetch;
            }
            crate::fetcher::PreparedStylesheetResponse::Ready(terminal) => {
                self.apply_completion(StylesheetCompletion::fetch(StylesheetFetchCompletion {
                    fetch: completion_fetch,
                    terminal: (*terminal).clone(),
                }));
                if let Some(on_published) = prepared.on_published {
                    on_published(&terminal);
                }
                return fetch;
            }
            crate::fetcher::PreparedStylesheetResponse::Pending(response) => response,
        };
        if poll_on_admission
            && let Poll::Ready(terminal) = response
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
        {
            self.apply_completion(StylesheetCompletion::fetch(StylesheetFetchCompletion {
                fetch: completion_fetch,
                terminal: terminal.clone(),
            }));
            if let Some(on_published) = prepared.on_published {
                on_published(&terminal);
            }
            return fetch;
        }
        let publish = self.stylesheet_completion_route(&fetcher);
        fetcher.spawn_stylesheet_task(Box::pin(async move {
            let terminal = response.await;
            completion_fetch.mark_transport_finished();
            publish(StylesheetCompletion::fetch(StylesheetFetchCompletion {
                fetch: completion_fetch,
                terminal: terminal.clone(),
            }));
            if let Some(on_published) = prepared.on_published {
                on_published(&terminal);
            }
        }));
        fetch
    }

    pub fn status(&mut self, node_id: NodeId, url: &Url) -> Option<bool> {
        let _ = self.drain_ready_completions();
        self.status_without_draining(node_id, url)
    }

    pub fn status_without_draining(&self, node_id: NodeId, url: &Url) -> Option<bool> {
        let entry = self.owner_fetches.get(&node_id)?;
        if entry.signature.url != *url {
            return None;
        }
        match self.fetch_status(&entry.fetch) {
            StylesheetFetchStatus::Pending => None,
            StylesheetFetchStatus::Ready => Some(true),
            StylesheetFetchStatus::Failed => Some(false),
        }
    }

    pub fn status_for_fetch(&mut self, fetch: &StylesheetFetch) -> Option<bool> {
        let _ = self.drain_ready_completions();
        self.status_for_fetch_without_draining(fetch)
    }

    pub fn status_for_fetch_without_draining(&self, fetch: &StylesheetFetch) -> Option<bool> {
        match self.fetch_status(fetch) {
            StylesheetFetchStatus::Pending => None,
            StylesheetFetchStatus::Ready => Some(true),
            StylesheetFetchStatus::Failed => Some(false),
        }
    }

    pub fn owner_link_fetch(
        &self,
        node_id: NodeId,
        signature: &DocumentBlockingStylesheetSignature,
    ) -> Option<StylesheetFetch> {
        let DocumentBlockingStylesheetSignature::Link { .. } = signature else {
            return None;
        };
        let entry = self.owner_fetches.get(&node_id)?;
        (entry.signature
            == StylesheetFetchSignature::try_from(signature)
                .expect("link blocking signature must have a fetch signature"))
        .then(|| entry.fetch.clone())
    }

    /// Returns the signature when `fetch` is still the exact blocking
    /// `<link>` operation owned by `node_id`.
    ///
    /// Connected `<link>` load/error events outlive physical fetch completion.
    /// Embedders use the canonical owner/fetch identity to relate that posted
    /// event back to the script-blocking signature captured by the parser,
    /// without comparing URLs or inventing a second operation identifier.
    pub fn blocking_link_signature_for_fetch(
        &self,
        node_id: NodeId,
        fetch: &StylesheetFetch,
    ) -> Option<&DocumentBlockingStylesheetSignature> {
        let entry = self.blocking_entries.get(&node_id)?;
        let StylesheetBlockingResource::Link(blocking_fetch) = &entry.resource else {
            return None;
        };
        blocking_fetch
            .ptr_eq(fetch)
            .then(|| entry.operation.signature())
    }

    /// Whether `fetch` is still the exact blocking `<link>` operation owned by
    /// `node_id`.
    pub fn owns_blocking_link_fetch(&self, node_id: NodeId, fetch: &StylesheetFetch) -> bool {
        self.blocking_link_signature_for_fetch(node_id, fetch)
            .is_some()
    }

    fn fetch_status(&self, fetch: &StylesheetFetch) -> StylesheetBlockingStatus {
        fetch.status()
    }

    fn blocking_entry_status(&self, entry: &StylesheetBlockingEntry) -> StylesheetBlockingStatus {
        match &entry.resource {
            StylesheetBlockingResource::Link(fetch) => self.fetch_status(fetch),
            StylesheetBlockingResource::StyleImports { status, .. } => *status,
        }
    }

    pub fn blocking_operation(
        &self,
        node_id: NodeId,
        signature: &DocumentBlockingStylesheetSignature,
    ) -> Option<StylesheetBlockingOperation> {
        let entry = self.blocking_entries.get(&node_id)?;
        (entry.operation.signature() == signature).then(|| entry.operation.clone())
    }

    pub fn status_for_blocking_operation(
        &self,
        operation: &StylesheetBlockingOperation,
    ) -> Option<StylesheetBlockingStatus> {
        let entry = self.blocking_entries.get(&operation.node_id())?;
        if !entry.operation.ptr_eq(operation) {
            return None;
        }
        Some(self.blocking_entry_status(entry))
    }

    pub fn blocks_script(
        &self,
        document: &(impl StylesheetBlockingReadView + ?Sized),
        node_id: NodeId,
    ) -> bool {
        self.blocks_script_in_scope(document, node_id, None)
    }

    pub fn blocks_script_in_scope(
        &self,
        document: &(impl StylesheetBlockingReadView + ?Sized),
        node_id: NodeId,
        resource_scope: Option<u64>,
    ) -> bool {
        let blockers = collect_document_owned_blocking_stylesheets_before(document, node_id);
        let signatures = blockers
            .iter()
            .map(|blocker| blocker.signature())
            .collect::<HashSet<_>>();
        self.blocking_entries.values().any(|entry| {
            entry.blocks_scripts
                && resource_scope.is_none_or(|scope| {
                    scope
                        == match &entry.resource {
                            StylesheetBlockingResource::Link(fetch) => fetch.resource_cache_scope(),
                            StylesheetBlockingResource::StyleImports { fetch, .. } => {
                                fetch.key.resource_scope
                            }
                        }
                })
                && self.blocking_entry_status(entry) == StylesheetBlockingStatus::Pending
                && (signatures.contains(entry.operation.signature())
                    || document_node_precedes(document, entry.operation.node_id(), node_id))
        })
    }

    fn blocks_on_blockers<'a>(
        &self,
        blockers: impl IntoIterator<Item = &'a DocumentOwnedBlockingStylesheet>,
    ) -> bool {
        let pending_signatures = self.pending_signatures();
        blockers
            .into_iter()
            .any(|blocker| pending_signatures.contains(blocker.signature()))
    }

    pub fn blocks_on_signatures<'a>(
        &self,
        signatures: impl IntoIterator<Item = &'a DocumentBlockingStylesheetSignature>,
    ) -> bool {
        let pending_signatures = self.pending_signatures();
        signatures
            .into_iter()
            .any(|signature| pending_signatures.contains(signature))
    }

    fn pending_signatures(&self) -> HashSet<DocumentBlockingStylesheetSignature> {
        self.pending_operations()
            .map(|operation| operation.signature().clone())
            .collect()
    }

    pub fn has_any_pending_entries(&self) -> bool {
        self.pending_operations().next().is_some()
    }

    pub fn pending_operations(&self) -> impl Iterator<Item = &StylesheetBlockingOperation> {
        self.blocking_entries.values().filter_map(|entry| {
            (entry.blocks_scripts
                && self.blocking_entry_status(entry) == StylesheetBlockingStatus::Pending)
                .then_some(&entry.operation)
        })
    }

    pub fn retire_resource_scope(&mut self, resource_cache_scope: u64) {
        self.url_fetches
            .retain(|(scope, _, _, _), _| *scope != resource_cache_scope);
        self.pending_import_transfers
            .retain(|key, _| key.resource_scope != resource_cache_scope);
    }

    pub fn owner_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.owner_fetches
            .keys()
            .chain(self.blocking_entries.keys())
            .copied()
    }

    /// Query script blockers for a particular embedding Document.
    pub fn has_pending_entries_matching(&self, mut includes: impl FnMut(NodeId) -> bool) -> bool {
        self.pending_operations()
            .any(|operation| includes(operation.node_id()))
    }

    pub fn invalidate_node(&mut self, node_id: NodeId) {
        self.owner_fetches.remove(&node_id);
        self.blocking_entries.remove(&node_id);
    }

    pub fn set_completion_wake(
        &mut self,
        completion_wake: Option<Arc<dyn Fn() + Send + Sync + 'static>>,
    ) {
        self.completion_wake = completion_wake;
    }

    /// Route future fetch completions to an outer stable owner source.
    ///
    /// Existing fetches retain the publisher captured when they started, so a
    /// Document replacement cannot silently rebind an old completion to the
    /// new owner generation.
    pub fn set_completion_publisher(
        &mut self,
        completion_publisher: Option<Arc<dyn Fn(StylesheetCompletion) + Send + Sync + 'static>>,
    ) {
        self.completion_publisher = completion_publisher;
    }

    pub fn apply_completion(
        &mut self,
        completion: StylesheetCompletion,
    ) -> Option<StylesheetFetch> {
        match completion.into_payload() {
            StylesheetCompletionPayload::Fetch(completion) => {
                let StylesheetFetchCompletion { fetch, terminal } = *completion;
                let terminal = Arc::new(terminal);
                if !fetch.finish(Arc::clone(&terminal)) || !fetch.claim_physical_observation() {
                    return None;
                }
                fetch.mark_transport_finished();
                self.ready_network_results
                    .push_back(StylesheetFetchNetworkResult {
                        fetch: Some(fetch.clone()),
                        blocking_operation: None,
                        document_url: fetch.document_url().clone(),
                        request_url: fetch.request_url().clone(),
                        render_blocking: fetch.render_blocking(),
                        owner_node_ids: Vec::new(),
                        start_monotonic_millis: fetch.start_monotonic_millis(),
                        terminal,
                    });
                Some(fetch)
            }
            StylesheetCompletionPayload::StyleImports(StylesheetImportCompletion {
                operation,
                fetch,
                graph,
            }) => {
                let mut owner_node_ids = Vec::new();
                let owner = operation.node_id();
                if let Some(entry) = self.blocking_entries.get_mut(&owner)
                    && let StylesheetBlockingResource::StyleImports {
                        fetch: current,
                        requests,
                        status: status @ StylesheetBlockingStatus::Pending,
                        completed_graph,
                    } = &mut entry.resource
                    && Arc::ptr_eq(current, &fetch)
                {
                    *status = if graph.successful() {
                        StylesheetBlockingStatus::Ready
                    } else {
                        StylesheetBlockingStatus::Failed
                    };
                    *completed_graph = Some(Arc::new(graph.clone()));
                    drop(requests.take());
                    owner_node_ids.push(owner);
                }
                if self
                    .pending_import_transfers
                    .get(&fetch.key)
                    .is_some_and(|pool| pool.strong_count() == 0)
                {
                    self.pending_import_transfers.remove(&fetch.key);
                }
                let (_, network_results) = graph.into_parts();
                for network_result in network_results {
                    if !network_result.claim_physical_observation() {
                        continue;
                    }
                    let render_blocking = network_result.render_blocking();
                    let (request_url, start_monotonic_millis, terminal) =
                        network_result.into_parts();
                    self.ready_network_results
                        .push_back(StylesheetFetchNetworkResult {
                            fetch: None,
                            blocking_operation: Some(operation.clone()),
                            document_url: operation.document_url().clone(),
                            request_url,
                            render_blocking,
                            owner_node_ids: owner_node_ids.clone(),
                            start_monotonic_millis,
                            terminal: Arc::new(terminal),
                        });
                }
                None
            }
        }
    }

    pub fn take_completed_import_graph_for_blocking_operation(
        &mut self,
        operation: &StylesheetBlockingOperation,
    ) -> Option<Arc<StylesheetImportGraphFetchResult>> {
        let entry = self.blocking_entries.get_mut(&operation.node_id())?;
        if !entry.operation.ptr_eq(operation) {
            return None;
        }
        let StylesheetBlockingResource::StyleImports {
            completed_graph, ..
        } = &mut entry.resource
        else {
            return None;
        };
        completed_graph.take()
    }

    pub fn drain_ready_completions(&mut self) -> Vec<StylesheetFetch> {
        let mut completed_fetches = Vec::new();
        while let Some(completion) = self.completion_source.pop_front() {
            completed_fetches.extend(self.apply_completion(completion));
        }
        completed_fetches
    }

    pub async fn wait_for_completion_arrival_without_timeout(&mut self) -> bool {
        self.completion_source.wait_for_arrival().await
    }

    pub fn enqueue_completion_for_testing(&self, node_id: NodeId, url: Url, successful: bool) {
        let fetch = self
            .owner_fetches
            .get(&node_id)
            .map(|entry| entry.fetch.clone())
            .expect("testing completion requires a discovered stylesheet entry");
        assert_eq!(fetch.request_url(), &url);
        let completion = StylesheetCompletion::fetch(StylesheetFetchCompletion {
            fetch,
            terminal: if successful {
                StylesheetFetchTerminal::ready(
                    moli_page_types::NavigationResponse::from_text_body(
                        Url::parse("https://example.com/style.css").expect("static url"),
                        200,
                        Vec::new(),
                        String::new(),
                    ),
                    true,
                )
            } else {
                StylesheetFetchTerminal::network_error("stylesheet load failed")
            },
        });
        if let Some(publisher) = &self.completion_publisher {
            publisher(completion);
        } else {
            let _ = self.completion_source.sender().send(completion);
        }
    }

    pub fn take_ready_network_results(&mut self) -> Vec<StylesheetFetchNetworkResult> {
        self.ready_network_results.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        future::Future,
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use moli_dom::native::NativeNodeId;

    use super::*;
    use crate::discovery::StylesheetElementRead;
    use crate::fetcher::StylesheetFetcher;

    struct TestStylesheetDocument {
        url: Url,
    }

    impl StylesheetBlockingReadView for TestStylesheetDocument {
        fn media_query_matches(&self, media: &str) -> bool {
            crate::discovery::default_screen_media_query_matches(
                media,
                self.document_is_quirks_mode(),
            )
        }

        fn stylesheet_element(&self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
            match node_id.index() {
                1 => Some(StylesheetElementRead::parser_created_html_link_for_test(
                    "print.css",
                    Some("print"),
                )),
                2 => Some(StylesheetElementRead::parser_created_html_link_for_test(
                    "screen.css",
                    None,
                )),
                _ => None,
            }
        }

        fn child_ids(&self, _node_id: NativeNodeId) -> Vec<NativeNodeId> {
            Vec::new()
        }

        fn child_text_content(&self, _node_id: NativeNodeId) -> String {
            String::new()
        }

        fn final_url_clone(&self) -> Option<Url> {
            Some(self.url.clone())
        }

        fn document_base_url_clone(&self) -> Option<Url> {
            Some(self.url.clone())
        }

        fn document_node_id(&self) -> NativeNodeId {
            NativeNodeId::new(0)
        }

        fn document_is_quirks_mode(&self) -> bool {
            false
        }

        fn document_order_stylesheet_candidate_ids_before(
            &self,
            _target_node_id: Option<NodeId>,
        ) -> Vec<NativeNodeId> {
            vec![NativeNodeId::new(1), NativeNodeId::new(2)]
        }
    }

    #[derive(Clone)]
    struct ImmediateStylesheetFetcher;

    #[tokio::test]
    async fn stylesheet_signature_fallback_uses_only_its_document_resource_scope() {
        let document = TestStylesheetDocument {
            url: Url::parse("https://example.test/").unwrap(),
        };
        let mut state = StylesheetBlockingState::default();
        let blocker = collect_document_owned_blocking_stylesheets(&document)
            .pop()
            .unwrap();
        state.discover_input(
            &PendingStylesheetFetcher,
            &document.url,
            NodeId::new(8),
            blocker.signature().clone(),
            blocker.render_blocking(),
        );
        let script = NodeId::new(3);
        assert!(state.blocks_script_in_scope(&document, script, Some(0)));
        assert!(!state.blocks_script_in_scope(&document, script, Some(1)));
    }

    fn spawn_test_stylesheet_task(task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
        tokio::spawn(task);
    }

    impl StylesheetFetcher for ImmediateStylesheetFetcher {
        fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
            spawn_test_stylesheet_task(task);
        }

        fn fetch_stylesheet_resource(
            &self,
            _document_url: Url,
            url: Url,
            _options: StylesheetFetchOptions,
        ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>> {
            Box::pin(async move {
                StylesheetFetchTerminal::ready(
                    moli_page_types::NavigationResponse::from_text_body(
                        url,
                        200,
                        vec![("content-type".to_owned(), b"text/css".to_vec())],
                        "body { color: black; }".to_owned(),
                    ),
                    true,
                )
            })
        }
    }

    #[derive(Clone)]
    struct PendingStylesheetFetcher;

    #[derive(Clone)]
    struct NoCacheStylesheetFetcher<F>(F);

    impl<F: StylesheetFetcher> StylesheetFetcher for NoCacheStylesheetFetcher<F> {
        fn resource_cache_scope(&self) -> u64 {
            self.0.resource_cache_scope()
        }

        fn reuse_completed_stylesheets(&self) -> bool {
            false
        }

        fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
            self.0.spawn_stylesheet_task(task);
        }

        fn fetch_stylesheet_resource(
            &self,
            document_url: Url,
            url: Url,
            options: StylesheetFetchOptions,
        ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>> {
            self.0.fetch_stylesheet_resource(document_url, url, options)
        }
    }

    #[derive(Clone)]
    struct ReferrerStylesheetFetcher(&'static str);

    impl StylesheetFetcher for ReferrerStylesheetFetcher {
        fn prepare_stylesheet_fetch_options(
            &self,
            options: StylesheetFetchOptions,
        ) -> StylesheetFetchOptions {
            options.with_document_referrer_policy(Some(self.0.to_owned()))
        }

        fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
            spawn_test_stylesheet_task(task);
        }

        fn fetch_stylesheet_resource(
            &self,
            document_url: Url,
            url: Url,
            options: StylesheetFetchOptions,
        ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>> {
            ImmediateStylesheetFetcher.fetch_stylesheet_resource(document_url, url, options)
        }
    }

    #[tokio::test]
    async fn document_policy_partitions_resources_without_rebinding_existing_owners() {
        let mut state = StylesheetBlockingState::default();
        let document = Url::parse("https://example.test/page").unwrap();
        let url = Url::parse("https://example.test/style.css").unwrap();
        let mut load = |owner, policy| {
            state.adopt_or_begin_link_load(
                &ReferrerStylesheetFetcher(policy),
                NodeId::new(owner),
                document.clone(),
                url.clone(),
                StylesheetFetchOptions::default(),
            )
        };
        let original = load(1, "origin");
        let readmitted = load(1, "no-referrer");
        assert!(original.ptr_eq(&readmitted));
        let changed = load(2, "no-referrer");
        assert!(!original.ptr_eq(&changed));
        assert!(changed.ptr_eq(&load(3, "no-referrer")));
        assert_eq!(
            original.options().document_referrer_policy(),
            Some("origin")
        );
        assert_eq!(
            changed.options().document_referrer_policy(),
            Some("no-referrer")
        );
    }

    impl StylesheetFetcher for PendingStylesheetFetcher {
        fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
            spawn_test_stylesheet_task(task);
        }

        fn fetch_stylesheet_resource(
            &self,
            _document_url: Url,
            _url: Url,
            _options: StylesheetFetchOptions,
        ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>> {
            Box::pin(std::future::pending())
        }
    }

    #[derive(Clone)]
    struct GatedStylesheetFetcher {
        gate: Arc<tokio::sync::Notify>,
        started: Arc<tokio::sync::Notify>,
        fetch_count: Arc<AtomicUsize>,
    }

    impl StylesheetFetcher for GatedStylesheetFetcher {
        fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
            spawn_test_stylesheet_task(task);
        }

        fn fetch_stylesheet_resource(
            &self,
            _document_url: Url,
            url: Url,
            _options: StylesheetFetchOptions,
        ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>> {
            let gate = Arc::clone(&self.gate);
            let started = Arc::clone(&self.started);
            let fetch_count = Arc::clone(&self.fetch_count);
            Box::pin(async move {
                fetch_count.fetch_add(1, Ordering::SeqCst);
                started.notify_one();
                gate.notified().await;
                StylesheetFetchTerminal::ready(
                    moli_page_types::NavigationResponse::from_text_body(
                        url,
                        200,
                        vec![("content-type".to_owned(), b"text/css".to_vec())],
                        "body { color: black; }".to_owned(),
                    ),
                    true,
                )
            })
        }
    }

    #[derive(Clone)]
    struct CountingStylesheetFetcher {
        fetch_count: Arc<AtomicUsize>,
    }

    impl StylesheetFetcher for CountingStylesheetFetcher {
        fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>) {
            spawn_test_stylesheet_task(task);
        }

        fn fetch_stylesheet_resource(
            &self,
            _document_url: Url,
            url: Url,
            _options: StylesheetFetchOptions,
        ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>> {
            let fetch_count = Arc::clone(&self.fetch_count);
            Box::pin(async move {
                fetch_count.fetch_add(1, Ordering::SeqCst);
                StylesheetFetchTerminal::ready(
                    moli_page_types::NavigationResponse::from_text_body(
                        url,
                        200,
                        vec![("content-type".to_owned(), b"text/css".to_vec())],
                        "body { color: black; }".to_owned(),
                    ),
                    true,
                )
            })
        }
    }

    #[test]
    fn stylesheet_fetch_identity_is_exact_and_clone_stable() {
        let document_url = Url::parse("https://example.com/").unwrap();
        let stylesheet_url = Url::parse("https://example.com/style.css").unwrap();
        let first = StylesheetFetch::new(
            0,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
            1.0,
            "link",
            None,
        );
        let first_clone = first.clone();
        let distinct = StylesheetFetch::new(
            0,
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
            1.0,
            "link",
            None,
        );
        let mut identities = HashSet::new();

        assert!(identities.insert(first.identity()));
        assert!(!identities.insert(first_clone.identity()));
        assert!(identities.insert(distinct.identity()));
        assert_eq!(identities.len(), 2);
    }

    #[tokio::test]
    async fn stylesheet_fetch_completion_signals_configured_wake() {
        let mut state = StylesheetBlockingState::default();
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_count_for_callback = Arc::clone(&wake_count);
        state.set_completion_wake(Some(Arc::new(move || {
            wake_count_for_callback.fetch_add(1, Ordering::SeqCst);
        })));

        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/style.css").expect("static stylesheet url");

        state.discover_link_url(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );

        assert_eq!(
            state.status_without_draining(node_id, &stylesheet_url),
            None
        );
        assert!(state.wait_for_completion_arrival_without_timeout().await);
        let _ = state.drain_ready_completions();

        assert_eq!(wake_count.load(Ordering::SeqCst), 1);
        assert_eq!(state.status(node_id, &stylesheet_url), Some(true));
    }

    #[tokio::test]
    async fn outer_completion_publisher_replaces_local_queue_and_wake() {
        let mut state = StylesheetBlockingState::default();
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_count_for_callback = Arc::clone(&wake_count);
        state.set_completion_wake(Some(Arc::new(move || {
            wake_count_for_callback.fetch_add(1, Ordering::SeqCst);
        })));
        let (completion_tx, mut completion_rx) = tokio::sync::mpsc::unbounded_channel();
        state.set_completion_publisher(Some(Arc::new(move |completion| {
            completion_tx
                .send(completion)
                .expect("outer completion test receiver must stay open");
        })));

        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/style.css").expect("static stylesheet url");
        state.discover_link_url(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );

        let completion = completion_rx
            .recv()
            .await
            .expect("outer publisher should receive the concrete completion");
        assert!(state.completion_source.is_empty());
        assert_eq!(wake_count.load(Ordering::SeqCst), 0);
        assert_eq!(
            state.status_without_draining(node_id, &stylesheet_url),
            None
        );

        let completed_fetch = state
            .apply_completion(completion)
            .expect("first terminal must return its exact fetch");
        assert!(
            state
                .owner_fetches
                .get(&node_id)
                .is_some_and(|entry| entry.fetch.ptr_eq(&completed_fetch))
        );
        assert_eq!(state.status(node_id, &stylesheet_url), Some(true));
    }

    #[tokio::test]
    async fn in_flight_fetch_keeps_the_publisher_captured_at_start() {
        let mut state = StylesheetBlockingState::default();
        let (first_tx, mut first_rx) = tokio::sync::mpsc::unbounded_channel();
        state.set_completion_publisher(Some(Arc::new(move |completion| {
            first_tx
                .send(completion)
                .expect("first completion receiver must stay open");
        })));
        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let fetch_count = Arc::new(AtomicUsize::new(0));
        let fetcher = GatedStylesheetFetcher {
            gate: Arc::clone(&gate),
            started,
            fetch_count,
        };
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/style.css").expect("static stylesheet url");
        state.discover_link_url(
            &fetcher,
            NodeId::new(1),
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        let (replacement_tx, mut replacement_rx) = tokio::sync::mpsc::unbounded_channel();
        state.set_completion_publisher(Some(Arc::new(move |completion| {
            replacement_tx
                .send(completion)
                .expect("replacement completion receiver must stay open");
        })));
        gate.notify_one();

        let _completion = first_rx
            .recv()
            .await
            .expect("in-flight fetch must retain its original publisher");
        assert!(matches!(
            replacement_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        assert!(state.completion_source.is_empty());
    }

    #[tokio::test]
    async fn duplicate_stylesheet_url_shares_fetch_and_marks_all_nodes_ready() {
        let mut state = StylesheetBlockingState::default();
        let fetch_count = Arc::new(AtomicUsize::new(0));
        let fetcher = CountingStylesheetFetcher {
            fetch_count: Arc::clone(&fetch_count),
        };
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/shared.css").expect("static stylesheet url");
        let first_node_id = NodeId::new(1);
        let second_node_id = NodeId::new(2);

        state.discover_link_url(
            &fetcher,
            first_node_id,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        state.discover_link_url(
            &fetcher,
            second_node_id,
            document_url,
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );

        assert!(state.wait_for_completion_arrival_without_timeout().await);
        let _ = state.drain_ready_completions();

        assert_eq!(
            fetch_count.load(Ordering::SeqCst),
            1,
            "duplicate stylesheet links should share the in-flight URL fetch"
        );
        assert_eq!(state.status(first_node_id, &stylesheet_url), Some(true));
        assert_eq!(state.status(second_node_id, &stylesheet_url), Some(true));
        let results = state.take_ready_network_results();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].request_url, stylesheet_url);
        assert!(
            results[0].owner_node_ids.is_empty(),
            "a shared fetch terminal is a physical observation, not a client delivery"
        );
    }

    #[tokio::test]
    async fn stale_fetch_completion_cannot_resolve_a_reprocessed_node() {
        let mut state = StylesheetBlockingState::default();
        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let first_url = Url::parse("https://example.com/a.css").expect("static stylesheet url");
        let second_url = Url::parse("https://example.com/b.css").expect("static stylesheet url");
        let first_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url.clone(),
            first_url.clone(),
            StylesheetFetchOptions::default(),
        );
        let second_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url.clone(),
            second_url.clone(),
            StylesheetFetchOptions::default(),
        );
        assert!(!first_fetch.ptr_eq(&second_fetch));

        state
            .completion_source
            .sender()
            .send(StylesheetCompletion::fetch(StylesheetFetchCompletion {
                fetch: first_fetch,
                terminal: StylesheetFetchTerminal::ready(
                    moli_page_types::NavigationResponse::from_text_body(
                        first_url,
                        200,
                        vec![("content-type".to_owned(), b"text/css".to_vec())],
                        "body { color: red; }".to_owned(),
                    ),
                    true,
                ),
            }))
            .expect("stale completion should enqueue");
        let _ = state.drain_ready_completions();

        assert_eq!(state.status_without_draining(node_id, &second_url), None);
        let results = state.take_ready_network_results();
        assert_eq!(results.len(), 1);
        assert!(results[0].owner_node_ids.is_empty());
    }

    #[tokio::test]
    async fn stale_style_import_completion_cannot_resolve_same_signature_aba() {
        use crate::discovery::{
            DocumentOwnedBlockingStylesheet, DocumentOwnedBlockingStylesheetCandidate,
            DocumentOwnedStylesheetDiscoveryInput,
        };

        fn input(node_id: NodeId, url: Url) -> DocumentOwnedStylesheetDiscoveryInput {
            let candidate = DocumentOwnedBlockingStylesheetCandidate::ParserCreatedStyleImport {
                node_id,
                urls: vec![url],
                render_blocking: false,
            };
            DocumentOwnedStylesheetDiscoveryInput::from(
                &DocumentOwnedBlockingStylesheet::from_candidate(&candidate),
            )
        }

        let mut state = StylesheetBlockingState::default();
        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let first_url = Url::parse("https://example.com/a.css").expect("static stylesheet url");
        let middle_url = Url::parse("https://example.com/b.css").expect("static stylesheet url");
        let first_a_input = input(node_id, first_url.clone());
        let middle_b_input = input(node_id, middle_url);

        state.discover_from_inputs(&PendingStylesheetFetcher, &document_url, [&first_a_input]);
        let first_a = state
            .blocking_operation(node_id, first_a_input.signature())
            .expect("first A operation");
        let StylesheetBlockingResource::StyleImports {
            fetch: first_fetch, ..
        } = &state.blocking_entries[&node_id].resource
        else {
            unreachable!()
        };
        let first_fetch = first_fetch.clone();
        state.discover_from_inputs(&PendingStylesheetFetcher, &document_url, [&middle_b_input]);
        state.discover_from_inputs(&PendingStylesheetFetcher, &document_url, [&first_a_input]);
        let current_a = state
            .blocking_operation(node_id, first_a_input.signature())
            .expect("current A operation");
        assert!(!first_a.ptr_eq(&current_a));
        let StylesheetBlockingResource::StyleImports {
            fetch: current_fetch,
            ..
        } = &state.blocking_entries[&node_id].resource
        else {
            unreachable!()
        };
        let current_fetch = current_fetch.clone();

        state
            .completion_source
            .sender()
            .send(StylesheetCompletion::style_imports(
                StylesheetImportCompletion {
                    operation: first_a.clone(),
                    fetch: first_fetch,
                    graph: StylesheetImportGraphFetchResult::new(
                        false,
                        vec![crate::types::StylesheetImportNetworkResult::new(
                            first_url.clone(),
                            1.0,
                            StylesheetFetchTerminal::network_error("stale A completion"),
                        )],
                    ),
                },
            ))
            .expect("stale import completion should enqueue");
        let _ = state.drain_ready_completions();

        assert_eq!(state.status_for_blocking_operation(&first_a), None);
        assert!(
            state
                .take_completed_import_graph_for_blocking_operation(&first_a)
                .is_none(),
            "a stale ABA completion must not publish retained install authority",
        );
        assert_eq!(
            state.status_for_blocking_operation(&current_a),
            Some(StylesheetBlockingStatus::Pending)
        );
        let stale_result = state
            .take_ready_network_results()
            .into_iter()
            .next()
            .expect("stale network observation");
        assert!(stale_result.owner_node_ids.is_empty());

        state
            .completion_source
            .sender()
            .send(StylesheetCompletion::style_imports(
                StylesheetImportCompletion {
                    operation: current_a.clone(),
                    fetch: current_fetch,
                    graph: StylesheetImportGraphFetchResult::new(
                        false,
                        vec![crate::types::StylesheetImportNetworkResult::new(
                            first_url,
                            2.0,
                            StylesheetFetchTerminal::network_error("current A completion"),
                        )],
                    ),
                },
            ))
            .expect("current import completion should enqueue");
        let _ = state.drain_ready_completions();

        assert_eq!(
            state.status_for_blocking_operation(&current_a),
            Some(StylesheetBlockingStatus::Failed)
        );
        let retained = state
            .take_completed_import_graph_for_blocking_operation(&current_a)
            .expect("the current operation must publish one retained graph");
        assert!(!retained.successful());
        assert_eq!(retained.network_results().len(), 1);
        assert!(
            state
                .take_completed_import_graph_for_blocking_operation(&current_a)
                .is_none(),
            "retained import installation authority must be one-shot",
        );
        assert_eq!(
            state.take_ready_network_results()[0].owner_node_ids,
            vec![node_id]
        );
    }

    #[tokio::test]
    async fn pending_stylesheet_import_transfer_survives_revocation_and_serves_multiple_owners() {
        let mut state = StylesheetBlockingState::default();
        let fetcher = GatedStylesheetFetcher {
            gate: Arc::default(),
            started: Arc::default(),
            fetch_count: Arc::default(),
        };
        let document = Url::parse("https://example.test/").unwrap();
        let url = document.join("style.css").unwrap();
        let first = NodeId::new(1);
        let second = NodeId::new(2);
        let signature = DocumentBlockingStylesheetSignature::ParserCreatedStyleImport {
            urls: vec![url.clone()],
        };
        let transfer_for = |state: &StylesheetBlockingState, node| {
            let StylesheetBlockingResource::StyleImports {
                requests: Some(requests),
                ..
            } = &state.blocking_entries[&node].resource
            else {
                panic!("owner must retain its admitted import request");
            };
            requests
                .original
                .as_ref()
                .unwrap()
                .get_or_start(url.clone(), |_| {
                    panic!("the import should already have been admitted")
                })
        };
        state.discover_input(&fetcher, &document, first, signature.clone(), false);
        let retired = state.blocking_operation(first, &signature).unwrap();
        fetcher.started.notified().await;
        let transfer = transfer_for(&state, first);

        state.invalidate_node(first);
        let second = state.adopt_or_begin_style_imports(
            &fetcher,
            &document,
            second,
            vec![url.clone()],
            false,
        );
        assert!(
            !state.has_any_pending_entries(),
            "a load-only owner does not gate scripts"
        );
        state.discover_input(&fetcher, &document, first, signature.clone(), false);
        let current = state.blocking_operation(first, &signature).unwrap();
        assert!(!retired.ptr_eq(&current));
        assert!(state.has_any_pending_entries());
        assert!(transfer.ptr_eq(&transfer_for(&state, current.node_id())));
        assert!(transfer.ptr_eq(&transfer_for(&state, second.node_id())));
        assert_eq!(state.pending_import_transfers.len(), 1);

        fetcher.gate.notify_one();
        for _ in 0..3 {
            assert!(state.wait_for_completion_arrival_without_timeout().await);
            let completion = state.completion_source.pop_front().unwrap();
            state.apply_completion(completion);
        }
        assert!(!state.has_any_pending_entries());
        assert!(state.pending_import_transfers.is_empty());
        assert!(
            state
                .take_completed_import_graph_for_blocking_operation(&retired)
                .is_none()
        );
        for owner in [current, second] {
            assert!(
                state
                    .take_completed_import_graph_for_blocking_operation(&owner)
                    .is_some()
            );
        }
        assert_eq!(fetcher.fetch_count.load(Ordering::SeqCst), 1);
        assert_eq!(state.take_ready_network_results().len(), 1);
    }

    #[tokio::test]
    async fn completed_parser_discovery_is_adopted_by_initial_owner_processing() {
        let mut state = StylesheetBlockingState::default();
        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/a.css").expect("static stylesheet url");
        let discovered_fetch = state.discover_link_url(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        state.enqueue_completion_for_testing(node_id, stylesheet_url.clone(), true);
        let _ = state.drain_ready_completions();

        let owner_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(discovered_fetch.ptr_eq(&owner_fetch));
    }

    #[tokio::test]
    async fn completed_fetch_is_sticky_for_a_late_compatible_owner() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/shared.css").expect("static stylesheet url");
        let first_fetch = state.discover_link_url(
            &ImmediateStylesheetFetcher,
            NodeId::new(1),
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        assert!(state.wait_for_completion_arrival_without_timeout().await);
        let _ = state.drain_ready_completions();

        let late_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            NodeId::new(2),
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(first_fetch.ptr_eq(&late_fetch));
        assert!(
            late_fetch
                .terminal()
                .is_some_and(|terminal| terminal.is_ready())
        );
    }

    #[tokio::test]
    async fn ownerless_pending_resource_does_not_block_and_is_adopted_by_a_late_owner() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/speculative.css").expect("static stylesheet url");

        let speculative = state.preload_stylesheet(
            &PendingStylesheetFetcher,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        assert!(
            !state.has_any_pending_entries(),
            "an ownerless physical resource must not enter the blocking set"
        );

        let adopted = state.adopt_or_begin_link_load(
            &PendingStylesheetFetcher,
            NodeId::new(1),
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(speculative.ptr_eq(&adopted));
        assert!(
            !state.has_any_pending_entries(),
            "binding a non-blocking client must not manufacture a blocker"
        );
    }

    #[tokio::test]
    async fn invalidating_an_unbound_owner_preserves_the_ownerless_resource() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/speculative.css").expect("static stylesheet url");
        let node_id = NodeId::new(1);

        let speculative = state.preload_stylesheet(
            &PendingStylesheetFetcher,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        state.invalidate_node(node_id);
        let adopted = state.adopt_or_begin_link_load(
            &PendingStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(
            speculative.ptr_eq(&adopted),
            "owner invalidation cannot discard a resource that was never bound to that owner"
        );
    }

    #[tokio::test]
    async fn invalidated_owner_readmission_reuses_the_in_flight_document_resource() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/shared.css").expect("static stylesheet url");
        let node_id = NodeId::new(1);
        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let fetch_count = Arc::new(AtomicUsize::new(0));
        let fetcher = GatedStylesheetFetcher {
            gate: Arc::clone(&gate),
            started: Arc::clone(&started),
            fetch_count: Arc::clone(&fetch_count),
        };

        let first = state.adopt_or_begin_link_load(
            &fetcher,
            node_id,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        started.notified().await;
        assert_eq!(fetch_count.load(Ordering::SeqCst), 1);

        state.invalidate_node(node_id);
        let readmitted = state.adopt_or_begin_link_load(
            &fetcher,
            node_id,
            document_url,
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );

        assert!(
            first.ptr_eq(&readmitted),
            "owner reprocessing must replace the client without duplicating a compatible physical request"
        );
        assert_eq!(fetch_count.load(Ordering::SeqCst), 1);

        gate.notify_one();
        assert!(state.wait_for_completion_arrival_without_timeout().await);
        let completed = state.drain_ready_completions();
        assert_eq!(completed.len(), 1);
        assert!(completed[0].ptr_eq(&readmitted));
        assert_eq!(state.status(node_id, &stylesheet_url), Some(true));
        assert_eq!(state.take_ready_network_results().len(), 1);
    }

    #[tokio::test]
    async fn ownerless_terminal_is_sticky_for_a_late_compatible_owner() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/speculative.css").expect("static stylesheet url");

        let speculative = state.preload_stylesheet(
            &ImmediateStylesheetFetcher,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        assert!(state.wait_for_completion_arrival_without_timeout().await);
        let _ = state.drain_ready_completions();
        let physical_results = state.take_ready_network_results();
        assert_eq!(physical_results.len(), 1);
        assert!(physical_results[0].owner_node_ids.is_empty());

        let adopted = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            NodeId::new(1),
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(speculative.ptr_eq(&adopted));
        assert!(
            adopted
                .terminal()
                .is_some_and(|terminal| terminal.is_ready())
        );
        assert!(
            state.take_ready_network_results().is_empty(),
            "late client attachment must not replay physical network facts"
        );
    }

    #[tokio::test]
    async fn ownerless_resources_keep_request_compatibility_boundaries() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://cdn.example.com/speculative.css").expect("static stylesheet url");
        let plain = StylesheetFetchOptions::default();
        let anonymous = StylesheetFetchOptions::from_link_attributes(
            Some("anonymous"),
            None,
            None,
            None,
            None,
            None,
        );

        let plain_fetch = state.preload_stylesheet(
            &PendingStylesheetFetcher,
            document_url.clone(),
            stylesheet_url.clone(),
            plain,
        );
        let anonymous_fetch = state.preload_stylesheet(
            &PendingStylesheetFetcher,
            document_url,
            stylesheet_url,
            anonymous,
        );

        assert!(!plain_fetch.ptr_eq(&anonymous_fetch));
    }

    #[tokio::test]
    async fn physical_key_keeps_mime_processing_compatibility_boundary() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/shared.css").expect("static stylesheet url");
        let standard = StylesheetFetchOptions::default();
        let quirks = StylesheetFetchOptions::default().with_quirks_mode_mime_compatibility(true);

        let standard_fetch = state.preload_stylesheet(
            &PendingStylesheetFetcher,
            document_url.clone(),
            stylesheet_url.clone(),
            standard,
        );
        let quirks_fetch = state.preload_stylesheet(
            &PendingStylesheetFetcher,
            document_url,
            stylesheet_url,
            quirks,
        );

        assert!(!standard_fetch.ptr_eq(&quirks_fetch));
    }

    #[tokio::test]
    async fn physical_key_ignores_fragment_nonce_and_fetch_priority() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let first_url =
            Url::parse("https://example.com/shared.css#first").expect("static stylesheet url");
        let second_url =
            Url::parse("https://example.com/shared.css#second").expect("static stylesheet url");
        let first_options = StylesheetFetchOptions::from_link_attributes(
            None,
            Some("no-referrer"),
            Some("sha256-shared"),
            Some("first-nonce"),
            Some("utf-8"),
            Some("low"),
        );
        let second_options = StylesheetFetchOptions::from_link_attributes(
            None,
            Some("no-referrer"),
            Some("sha256-shared"),
            Some("second-nonce"),
            Some("utf-8"),
            Some("high"),
        );

        let first = state.discover_link_url(
            &PendingStylesheetFetcher,
            NodeId::new(1),
            document_url.clone(),
            first_url,
            first_options,
        );
        let second = state.discover_link_url(
            &PendingStylesheetFetcher,
            NodeId::new(2),
            document_url,
            second_url,
            second_options,
        );

        assert!(first.ptr_eq(&second));
        assert_eq!(
            first.request_url().as_str(),
            "https://example.com/shared.css"
        );
    }

    #[tokio::test]
    async fn physical_fetch_preserves_integrity_attribute_whitespace() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").unwrap();
        let stylesheet_url = Url::parse("https://example.com/shared.css").unwrap();
        let mut fetches = Vec::new();
        for (index, integrity) in [
            None,
            Some(""),
            Some("     "),
            Some("sha256-foo"),
            Some(" sha256-foo "),
        ]
        .into_iter()
        .enumerate()
        {
            let options = StylesheetFetchOptions::from_link_attributes(
                None, None, integrity, None, None, None,
            );
            fetches.push(state.discover_link_url(
                &PendingStylesheetFetcher,
                NodeId::new(index + 1),
                document_url.clone(),
                stylesheet_url.clone(),
                options,
            ));
        }

        assert!(fetches[0].ptr_eq(&fetches[1]));
        assert!(!fetches[0].ptr_eq(&fetches[2]));
        assert!(!fetches[3].ptr_eq(&fetches[4]));
        assert_eq!(fetches[2].options().integrity(), Some("     "));
        assert_eq!(fetches[4].options().integrity(), Some(" sha256-foo "));
    }

    #[tokio::test]
    async fn physical_key_keeps_request_compatibility_boundaries() {
        let mut state = StylesheetBlockingState::default();
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://cdn.example.com/shared.css").expect("static stylesheet url");
        let plain = StylesheetFetchOptions::from_link_attributes(
            None,
            Some("no-referrer"),
            Some("sha256-first"),
            None,
            Some("utf-8"),
            None,
        );
        let anonymous = StylesheetFetchOptions::from_link_attributes(
            Some("anonymous"),
            Some("no-referrer"),
            Some("sha256-first"),
            None,
            Some("utf-8"),
            None,
        );
        let different_integrity = StylesheetFetchOptions::from_link_attributes(
            None,
            Some("no-referrer"),
            Some("sha256-second"),
            None,
            Some("utf-8"),
            None,
        );

        let plain_fetch = state.discover_link_url(
            &PendingStylesheetFetcher,
            NodeId::new(1),
            document_url.clone(),
            stylesheet_url.clone(),
            plain,
        );
        let anonymous_fetch = state.discover_link_url(
            &PendingStylesheetFetcher,
            NodeId::new(2),
            document_url.clone(),
            stylesheet_url.clone(),
            anonymous,
        );
        let different_integrity_fetch = state.discover_link_url(
            &PendingStylesheetFetcher,
            NodeId::new(3),
            document_url,
            stylesheet_url,
            different_integrity,
        );

        assert!(!plain_fetch.ptr_eq(&anonymous_fetch));
        assert!(!plain_fetch.ptr_eq(&different_integrity_fetch));
    }

    #[tokio::test]
    async fn duplicate_terminal_keeps_first_terminal_and_one_physical_observation() {
        let mut state = StylesheetBlockingState::default();
        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/shared.css").expect("static stylesheet url");
        let fetch = state.discover_link_url(
            &PendingStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );

        state.enqueue_completion_for_testing(node_id, stylesheet_url.clone(), true);
        state.enqueue_completion_for_testing(node_id, stylesheet_url, false);
        let _ = state.drain_ready_completions();

        assert!(fetch.terminal().is_some_and(|terminal| terminal.is_ready()));
        assert_eq!(state.take_ready_network_results().len(), 1);
    }

    #[tokio::test]
    async fn disabled_cache_refetches_completed_resources_for_new_and_readmitted_owners() {
        for same_owner in [false, true] {
            let mut state = StylesheetBlockingState::default();
            let document_url = Url::parse("https://example.com/").unwrap();
            let url = Url::parse("https://example.com/a.css").unwrap();
            let first_owner = NodeId::new(1);
            let first = state.adopt_or_begin_link_load(
                &PendingStylesheetFetcher,
                first_owner,
                document_url.clone(),
                url.clone(),
                StylesheetFetchOptions::default(),
            );
            complete_cached_resource(&first);
            let next_owner = if same_owner {
                state.invalidate_node(first_owner);
                first_owner
            } else {
                NodeId::new(2)
            };
            let fetcher = NoCacheStylesheetFetcher(PendingStylesheetFetcher);
            let next = state.adopt_or_begin_link_load(
                &fetcher,
                next_owner,
                document_url.clone(),
                url.clone(),
                StylesheetFetchOptions::default(),
            );
            assert!(
                !first.ptr_eq(&next),
                "completed material cannot bypass the new request"
            );
            assert!(
                first.terminal().unwrap().is_ready(),
                "existing consumers keep their response"
            );
            assert!(next.terminal().is_none());
            let concurrent = state.adopt_or_begin_link_load(
                &fetcher,
                NodeId::new(3),
                document_url.clone(),
                url.clone(),
                StylesheetFetchOptions::default(),
            );
            assert!(
                next.ptr_eq(&concurrent),
                "pending transfers still coalesce with caching disabled"
            );
            let adopted = state.adopt_or_begin_link_load(
                &fetcher,
                next_owner,
                document_url,
                url,
                StylesheetFetchOptions::default(),
            );
            assert!(
                next.ptr_eq(&adopted),
                "rediscovery of an existing owner is not a new load"
            );
        }
    }

    fn complete_cached_resource(fetch: &StylesheetFetch) {
        fetch.mark_transport_finished();
        assert!(fetch.finish(Arc::new(StylesheetFetchTerminal::ready(
            moli_page_types::NavigationResponse::from_text_body(
                fetch.request_url().clone(),
                200,
                vec![("content-type".into(), b"text/css".to_vec())],
                "body{color:red}".into(),
            ),
            true,
        ))));
    }

    #[tokio::test]
    async fn disabled_cache_preserves_preload_adoption_once_before_or_after_completion() {
        for completed_before_adoption in [false, true] {
            let mut state = StylesheetBlockingState::default();
            let document_url = Url::parse("https://example.com/").unwrap();
            let url = Url::parse("https://example.com/preload.css").unwrap();
            let fetcher = NoCacheStylesheetFetcher(PendingStylesheetFetcher);
            let preload = state.preload_stylesheet(
                &fetcher,
                document_url.clone(),
                url.clone(),
                StylesheetFetchOptions::default(),
            );
            if completed_before_adoption {
                complete_cached_resource(&preload);
            }
            let consumer = state.adopt_or_begin_link_load(
                &fetcher,
                NodeId::new(1),
                document_url.clone(),
                url.clone(),
                StylesheetFetchOptions::default(),
            );
            assert!(
                preload.ptr_eq(&consumer),
                "an unused preload supplies its first stylesheet consumer"
            );
            if !completed_before_adoption {
                let concurrent = state.adopt_or_begin_link_load(
                    &fetcher,
                    NodeId::new(2),
                    document_url.clone(),
                    url.clone(),
                    StylesheetFetchOptions::default(),
                );
                assert!(consumer.ptr_eq(&concurrent));
                complete_cached_resource(&preload);
            }
            let fresh = state.adopt_or_begin_link_load(
                &fetcher,
                NodeId::new(3),
                document_url,
                url,
                StylesheetFetchOptions::default(),
            );
            assert!(
                !consumer.ptr_eq(&fresh),
                "a consumed preload cannot become a sticky response cache"
            );
        }
    }

    #[tokio::test]
    async fn completed_same_url_reprocess_reuses_the_sticky_document_resource() {
        let mut state = StylesheetBlockingState::default();
        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://example.com/a.css").expect("static stylesheet url");
        let first_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url.clone(),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        state.enqueue_completion_for_testing(node_id, stylesheet_url.clone(), true);
        let _ = state.drain_ready_completions();
        state.invalidate_node(node_id);

        let second_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(first_fetch.ptr_eq(&second_fetch));
        assert!(
            second_fetch
                .terminal()
                .is_some_and(|terminal| terminal.is_ready())
        );
    }

    #[tokio::test]
    async fn same_url_in_different_document_fetch_contexts_is_not_shared() {
        let mut state = StylesheetBlockingState::default();
        let stylesheet_url =
            Url::parse("https://cdn.example.com/a.css").expect("static stylesheet url");
        let first_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            NodeId::new(1),
            Url::parse("https://first.example/").expect("static document url"),
            stylesheet_url.clone(),
            StylesheetFetchOptions::default(),
        );
        let second_fetch = state.adopt_or_begin_link_load(
            &ImmediateStylesheetFetcher,
            NodeId::new(2),
            Url::parse("https://second.example/").expect("static document url"),
            stylesheet_url,
            StylesheetFetchOptions::default(),
        );

        assert!(!first_fetch.ptr_eq(&second_fetch));
    }

    #[tokio::test]
    async fn same_url_with_different_link_request_options_is_not_shared() {
        let mut state = StylesheetBlockingState::default();
        let node_id = NodeId::new(1);
        let document_url = Url::parse("https://example.com/").expect("static document url");
        let stylesheet_url =
            Url::parse("https://cdn.example.com/a.css").expect("static stylesheet url");
        let anonymous = StylesheetFetchOptions::from_link_attributes(
            Some("anonymous"),
            Some("no-referrer"),
            Some("sha256-first"),
            None,
            None,
            Some("low"),
        );
        let credentials = StylesheetFetchOptions::from_link_attributes(
            Some("use-credentials"),
            Some("origin"),
            Some("sha256-second"),
            None,
            None,
            Some("high"),
        );

        let first_fetch = state.adopt_or_begin_link_load(
            &PendingStylesheetFetcher,
            node_id,
            document_url.clone(),
            stylesheet_url.clone(),
            anonymous.clone(),
        );
        let second_fetch = state.adopt_or_begin_link_load(
            &PendingStylesheetFetcher,
            node_id,
            document_url,
            stylesheet_url,
            credentials.clone(),
        );

        assert!(!first_fetch.ptr_eq(&second_fetch));
        assert_eq!(first_fetch.options(), &anonymous);
        assert_eq!(second_fetch.options(), &credentials);
    }

    #[tokio::test]
    async fn document_wide_discovery_skips_load_only_media_stylesheets() {
        let document = TestStylesheetDocument {
            url: Url::parse("https://example.com/page.html").expect("static document url"),
        };
        let mut state = StylesheetBlockingState::default();

        state.discover_from_document(&ImmediateStylesheetFetcher, &document);
        assert!(state.wait_for_completion_arrival_without_timeout().await);
        let _ = state.drain_ready_completions();

        let results = state.take_ready_network_results();
        assert_eq!(results.len(), 1);
        assert!(results[0].request_url.as_str().ends_with("/screen.css"));
    }
}
