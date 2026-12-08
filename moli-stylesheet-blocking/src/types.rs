use std::{
    collections::HashMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use moli_dom::NodeId;
use parking_lot::Mutex;
use url::Url;

use crate::discovery::DocumentBlockingStylesheetSignature;
use crate::fetcher::{StylesheetFetch, StylesheetFetchOptions, StylesheetFetchTerminal};

pub(crate) struct StylesheetFetchEntry {
    pub(crate) signature: StylesheetFetchSignature,
    pub(crate) fetch: StylesheetFetch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StylesheetFetchSignature {
    pub(crate) url: Url,
    pub(crate) options: StylesheetFetchOptions,
}

impl TryFrom<&DocumentBlockingStylesheetSignature> for StylesheetFetchSignature {
    type Error = ();

    fn try_from(signature: &DocumentBlockingStylesheetSignature) -> Result<Self, Self::Error> {
        match signature {
            DocumentBlockingStylesheetSignature::Link { url, options } => Ok(Self {
                url: url.clone(),
                options: options.clone(),
            }),
            DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { .. } => Err(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylesheetBlockingStatus {
    Pending,
    Ready,
    Failed,
}

pub(crate) type StylesheetFetchStatus = StylesheetBlockingStatus;

#[derive(Debug)]
pub(crate) struct StylesheetFetchCompletion {
    pub(crate) fetch: StylesheetFetch,
    pub(crate) terminal: StylesheetFetchTerminal,
}

#[derive(Clone)]
pub struct StylesheetBlockingOperation(Arc<StylesheetBlockingOperationIdentity>);

#[derive(Debug)]
struct StylesheetBlockingOperationIdentity {
    node_id: NodeId,
    document_url: Url,
    signature: DocumentBlockingStylesheetSignature,
}

impl StylesheetBlockingOperation {
    pub(crate) fn new(
        node_id: NodeId,
        document_url: Url,
        signature: DocumentBlockingStylesheetSignature,
    ) -> Self {
        Self(Arc::new(StylesheetBlockingOperationIdentity {
            node_id,
            document_url,
            signature,
        }))
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn node_id(&self) -> NodeId {
        self.0.node_id
    }

    pub fn signature(&self) -> &DocumentBlockingStylesheetSignature {
        &self.0.signature
    }

    pub(crate) fn document_url(&self) -> &Url {
        &self.0.document_url
    }
}

impl std::fmt::Debug for StylesheetBlockingOperation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StylesheetBlockingOperation")
            .field("node_id", &self.node_id())
            .field("document_url", &self.document_url())
            .field("signature", &self.signature())
            .finish_non_exhaustive()
    }
}

pub(crate) struct StylesheetBlockingEntry {
    pub(crate) operation: StylesheetBlockingOperation,
    pub(crate) resource: StylesheetBlockingResource,
    pub(crate) blocks_scripts: bool,
}

pub(crate) enum StylesheetBlockingResource {
    Link(StylesheetFetch),
    StyleImports {
        fetch: Arc<StylesheetImportFetch>,
        status: StylesheetFetchStatus,
        completed_graph: Option<Arc<StylesheetImportGraphFetchResult>>,
    },
}

impl StylesheetBlockingResource {
    pub(crate) fn pending_style_imports(fetch: Arc<StylesheetImportFetch>) -> Self {
        Self::StyleImports {
            fetch,
            status: StylesheetBlockingStatus::Pending,
            completed_graph: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct StylesheetImportKey {
    pub(crate) resource_scope: u64,
    pub(crate) document_url: Url,
    pub(crate) url_identities: Vec<Url>,
}

impl StylesheetImportKey {
    pub(crate) fn new(
        resource_scope: u64,
        operation: &StylesheetBlockingOperation,
        urls: &[Url],
    ) -> Self {
        Self {
            resource_scope,
            document_url: operation.document_url().clone(),
            url_identities: urls
                .iter()
                .map(moli_css_parse::stylesheet_import_url_identity)
                .collect(),
        }
    }
}

pub(crate) struct StylesheetImportFetch {
    pub(crate) key: Arc<StylesheetImportKey>,
    pub(crate) finished: AtomicBool,
    pub(crate) requests: Mutex<Option<StylesheetImportRequests>>,
}

type SharedImportRequest = Shared<BoxFuture<'static, StylesheetImportNetworkResult>>;

/// Share transfers between revisions of one pending inline import graph.
/// Each revision waits for the requests reachable from its own roots.
#[derive(Clone, Default)]
pub struct StylesheetImportRequests {
    shared: Arc<Mutex<HashMap<Url, SharedImportRequest>>>,
    readmitted_roots: Arc<HashMap<Url, Arc<OnceLock<SharedImportRequest>>>>,
}

impl StylesheetImportRequests {
    /// Give a newly added root its own Fetch admission. Older revisions and
    /// their subscribers keep the transfer they already admitted.
    pub(crate) fn readmit_root(&mut self, identity: Url) {
        Arc::make_mut(&mut self.readmitted_roots).insert(identity, Arc::default());
    }

    pub fn get_or_start(
        &self,
        url: Url,
        start: impl FnOnce(Url) -> BoxFuture<'static, StylesheetImportNetworkResult>,
    ) -> SharedImportRequest {
        let identity = moli_css_parse::stylesheet_import_url_identity(&url);
        if let Some(request) = self.readmitted_roots.get(&identity) {
            return request.get_or_init(|| start(url).shared()).clone();
        }
        self.shared
            .lock()
            .entry(identity)
            .or_insert_with(|| start(url).shared())
            .clone()
    }
}

#[derive(Debug, Clone)]
pub struct StylesheetImportGraphFetchResult {
    pub(crate) successful: bool,
    pub(crate) network_results: Vec<StylesheetImportNetworkResult>,
}

impl StylesheetImportGraphFetchResult {
    pub fn new(successful: bool, network_results: Vec<StylesheetImportNetworkResult>) -> Self {
        Self {
            successful,
            network_results,
        }
    }

    pub fn successful(&self) -> bool {
        self.successful
    }

    pub fn network_results(&self) -> &[StylesheetImportNetworkResult] {
        &self.network_results
    }

    /// Drop any detached parse that still remains after the installation batch.
    /// The terminal responses can still be replayed for later owners.
    pub fn discard_parsed_responses(&self) {
        for parsed in self
            .network_results
            .iter()
            .filter_map(StylesheetImportNetworkResult::parsed_stylesheet)
        {
            parsed.discard();
        }
    }

    pub fn into_parts(self) -> (bool, Vec<StylesheetImportNetworkResult>) {
        (self.successful, self.network_results)
    }
}

pub(crate) struct StylesheetImportCompletion {
    pub(crate) operation: StylesheetBlockingOperation,
    pub(crate) fetch: Arc<StylesheetImportFetch>,
    pub(crate) graph: StylesheetImportGraphFetchResult,
}

/// A detached parse can be transferred to the renderer once. Network records
/// and graph subscribers share this slot, so archiving either cannot pin the
/// detached tree after installation.
#[derive(Debug, Clone)]
pub struct StylesheetImportParsedResponse(Arc<Mutex<Option<moli_css_parse::CssNativeStylesheet>>>);

impl StylesheetImportParsedResponse {
    pub fn new(stylesheet: moli_css_parse::CssNativeStylesheet) -> Self {
        Self(Arc::new(Mutex::new(Some(stylesheet))))
    }

    pub fn take_if(
        &self,
        matches: impl FnOnce(&moli_css_parse::CssNativeStylesheet) -> bool,
    ) -> Option<moli_css_parse::CssNativeStylesheet> {
        let mut stylesheet = self.0.lock();
        if stylesheet.as_ref().is_some_and(matches) {
            return stylesheet.take();
        }
        None
    }

    pub fn discard(&self) {
        drop(self.take_if(|_| true));
    }
}

#[derive(Debug, Clone)]
pub struct StylesheetImportNetworkResult {
    pub(crate) request_url: Url,
    pub(crate) start_unix_millis: f64,
    pub(crate) terminal: StylesheetFetchTerminal,
    parsed_stylesheet: Option<StylesheetImportParsedResponse>,
    observed: Arc<AtomicBool>,
}

impl StylesheetImportNetworkResult {
    pub fn new(
        request_url: Url,
        start_unix_millis: f64,
        terminal: StylesheetFetchTerminal,
    ) -> Self {
        Self {
            request_url,
            start_unix_millis,
            terminal,
            parsed_stylesheet: None,
            observed: Arc::default(),
        }
    }

    pub fn set_parsed_stylesheet(&mut self, stylesheet: moli_css_parse::CssNativeStylesheet) {
        self.parsed_stylesheet = Some(StylesheetImportParsedResponse::new(stylesheet));
    }

    pub fn parsed_stylesheet(&self) -> Option<&StylesheetImportParsedResponse> {
        self.parsed_stylesheet.as_ref()
    }

    pub fn request_url(&self) -> &Url {
        &self.request_url
    }

    pub fn start_unix_millis(&self) -> f64 {
        self.start_unix_millis
    }

    pub fn terminal(&self) -> &StylesheetFetchTerminal {
        &self.terminal
    }

    pub(crate) fn claim_physical_observation(&self) -> bool {
        !self.observed.swap(true, Ordering::Relaxed)
    }

    pub fn into_parts(self) -> (Url, f64, StylesheetFetchTerminal) {
        (self.request_url, self.start_unix_millis, self.terminal)
    }
}

pub struct StylesheetCompletion(StylesheetCompletionPayload);

pub(crate) enum StylesheetCompletionPayload {
    Fetch(Box<StylesheetFetchCompletion>),
    StyleImports(StylesheetImportCompletion),
}

impl StylesheetCompletion {
    pub(crate) fn fetch(completion: StylesheetFetchCompletion) -> Self {
        Self(StylesheetCompletionPayload::Fetch(Box::new(completion)))
    }

    pub(crate) fn style_imports(completion: StylesheetImportCompletion) -> Self {
        Self(StylesheetCompletionPayload::StyleImports(completion))
    }

    pub(crate) fn into_payload(self) -> StylesheetCompletionPayload {
        self.0
    }
}

impl std::fmt::Debug for StylesheetCompletion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StylesheetCompletion")
            .finish_non_exhaustive()
    }
}
