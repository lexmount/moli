use std::{
    collections::{HashMap, hash_map::Entry},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_util::future::{BoxFuture, FutureExt, Shared, WeakShared};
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
    pub(crate) render_blocking: bool,
}

pub(crate) enum StylesheetBlockingResource {
    Link(StylesheetFetch),
    StyleImports {
        fetch: Arc<StylesheetImportFetch>,
        requests: Option<StylesheetImportFetchRequests>,
        status: StylesheetFetchStatus,
        completed_graph: Option<Arc<StylesheetImportGraphFetchResult>>,
    },
}

impl StylesheetBlockingResource {
    pub(crate) fn pending_style_imports(
        fetch: Arc<StylesheetImportFetch>,
        requests: StylesheetImportFetchRequests,
    ) -> Self {
        Self::StyleImports {
            fetch,
            requests: Some(requests),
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
}

/// Identity of a live import rule, including the sheet that allocated it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct StylesheetImportRuleId {
    stylesheet: u64,
    edge: u64,
}

impl StylesheetImportRuleId {
    pub fn new(stylesheet: u64, edge: u64) -> Self {
        Self { stylesheet, edge }
    }
}

pub struct StylesheetImportRule {
    pub id: StylesheetImportRuleId,
    pub url: Url,
    pub import_options: Option<crate::StylesheetFetchOptions>,
}

pub struct StylesheetImportRequestGroup {
    pub rule: Option<StylesheetImportRuleId>,
    pub urls: Vec<Url>,
    pub requests: Option<StylesheetImportRequests>,
}

#[derive(Clone, Default)]
pub(crate) struct StylesheetImportFetchRequests {
    pub(crate) original: Option<StylesheetImportRequests>,
    pub(crate) inserted: HashMap<StylesheetImportRuleId, StylesheetImportRequests>,
}

type ImportRequest = BoxFuture<'static, StylesheetImportNetworkResult>;
type SharedImportRequest = Shared<ImportRequest>;

/// A pending transfer can be joined by another stylesheet. Each participating
/// owner keeps its own request handle through installation and CSSOM edits.
#[derive(Default)]
pub(crate) struct StylesheetImportTransfers(Mutex<HashMap<Url, WeakShared<ImportRequest>>>);

impl StylesheetImportTransfers {
    fn get_or_start(
        self: &Arc<Self>,
        identity: Url,
        url: Url,
        start: impl FnOnce(Url) -> ImportRequest,
    ) -> SharedImportRequest {
        let mut transfers = self.0.lock();
        if let Some(transfer) = transfers.get(&identity).and_then(WeakShared::upgrade) {
            return transfer;
        }
        let future = start(url);
        // The pool only keeps weak request handles, so a transfer can keep it
        // alive until completion even if its initiating stylesheet is removed.
        let pool = Arc::clone(self);
        let completed = identity.clone();
        let transfer = async move {
            let result = future.await;
            // A live entry cannot be replaced while its transfer is pending.
            pool.0.lock().remove(&completed);
            result
        }
        .boxed()
        .shared();
        transfers.insert(identity, transfer.downgrade().expect("new import transfer"));
        transfer
    }
}

/// Requests admitted by one set of live rules. Retained rules can continue to
/// use their completed results, including responses with Cache-Control: no-store.
#[derive(Clone, Default)]
pub struct StylesheetImportRequests {
    owned: Arc<Mutex<HashMap<Url, SharedImportRequest>>>,
    transfers: Option<Arc<StylesheetImportTransfers>>,
}

impl StylesheetImportRequests {
    pub(crate) fn with_transfers(transfers: Arc<StylesheetImportTransfers>) -> Self {
        Self {
            transfers: Some(transfers),
            ..Self::default()
        }
    }

    pub fn get_or_start(
        &self,
        url: Url,
        start: impl FnOnce(Url) -> ImportRequest,
    ) -> SharedImportRequest {
        let mut owned = self.owned.lock();
        let slot = match owned.entry(moli_css_parse::stylesheet_import_url_identity(&url)) {
            Entry::Occupied(entry) => return entry.get().clone(),
            Entry::Vacant(slot) => slot,
        };
        let transfer = if let Some(transfers) = &self.transfers
            && url.scheme() != "data"
        {
            transfers.get_or_start(slot.key().clone(), url, start)
        } else {
            start(url).shared()
        };
        slot.insert(transfer).clone()
    }
}

#[derive(Debug, Clone)]
pub struct StylesheetImportGraphFetchResult {
    pub(crate) successful: bool,
    network_results: Vec<StylesheetImportNetworkResult>,
    response_groups: Vec<(Option<StylesheetImportRuleId>, Range<usize>)>,
}

impl StylesheetImportGraphFetchResult {
    pub fn new(successful: bool, network_results: Vec<StylesheetImportNetworkResult>) -> Self {
        Self {
            successful,
            network_results,
            response_groups: Vec::new(),
        }
    }

    pub fn from_response_groups(
        successful: bool,
        mut groups: Vec<(
            Option<StylesheetImportRuleId>,
            Vec<StylesheetImportNetworkResult>,
        )>,
    ) -> Self {
        if groups.len() == 1 && groups[0].0.is_none() {
            return Self::new(successful, groups.pop().expect("unscoped import group").1);
        }
        let mut result = Self::new(successful, Vec::new());
        for (rule, responses) in groups {
            let start = result.network_results.len();
            result.network_results.extend(responses);
            result
                .response_groups
                .push((rule, start..result.network_results.len()));
        }
        result
    }

    pub fn successful(&self) -> bool {
        self.successful
    }

    /// An inserted rule owns the results for its entire import subtree.
    /// The original parser graph has no rule-specific response group.
    pub fn response_groups(
        &self,
    ) -> impl Iterator<
        Item = (
            Option<StylesheetImportRuleId>,
            &[StylesheetImportNetworkResult],
        ),
    > {
        self.response_groups
            .is_empty()
            .then_some((None, self.network_results.as_slice()))
            .into_iter()
            .chain(
                self.response_groups
                    .iter()
                    .map(|(rule, range)| (*rule, &self.network_results[range.clone()])),
            )
    }

    pub fn network_results(&self) -> &[StylesheetImportNetworkResult] {
        &self.network_results
    }

    /// Drop any detached parse that still remains after the installation batch.
    /// The terminal responses can still be replayed for later owners.
    pub fn discard_parsed_responses(&self) {
        for parsed in self
            .network_results()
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

    /// Inspect the detached rules before installation transfers the parse.
    pub fn snapshot(&self) -> Option<moli_css_parse::CssNativeStylesheet> {
        self.0.lock().clone()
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
    pub(crate) start_monotonic_millis: f64,
    pub(crate) terminal: StylesheetFetchTerminal,
    parsed_stylesheet: Option<StylesheetImportParsedResponse>,
    observed: Arc<AtomicBool>,
    import_options: Option<crate::StylesheetFetchOptions>,
    render_blocking: bool,
}

impl StylesheetImportNetworkResult {
    pub fn new(
        request_url: Url,
        start_monotonic_millis: f64,
        terminal: StylesheetFetchTerminal,
    ) -> Self {
        Self {
            request_url,
            start_monotonic_millis,
            terminal,
            parsed_stylesheet: None,
            observed: Arc::default(),
            import_options: None,
            render_blocking: false,
        }
    }

    pub fn with_render_blocking(mut self, render_blocking: bool) -> Self {
        self.render_blocking = render_blocking;
        self
    }

    pub fn render_blocking(&self) -> bool {
        self.render_blocking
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

    pub fn start_monotonic_millis(&self) -> f64 {
        self.start_monotonic_millis
    }

    pub fn terminal(&self) -> &StylesheetFetchTerminal {
        &self.terminal
    }

    pub fn with_import_options(mut self, options: Option<crate::StylesheetFetchOptions>) -> Self {
        self.import_options = options;
        self
    }

    pub fn import_options(&self) -> Option<&crate::StylesheetFetchOptions> {
        self.import_options.as_ref()
    }

    pub(crate) fn claim_physical_observation(&self) -> bool {
        !self.observed.swap(true, Ordering::Relaxed)
    }

    pub fn into_parts(self) -> (Url, f64, StylesheetFetchTerminal) {
        (self.request_url, self.start_monotonic_millis, self.terminal)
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
