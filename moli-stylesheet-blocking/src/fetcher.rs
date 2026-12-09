use std::{
    future::Future,
    hash::{Hash, Hasher},
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

use moli_dom::NodeId;
use moli_fetch::{RequestCredentialsMode, RequestMode, ResourceRenderBlockingTiming};
use moli_page_types::NavigationResponse;
use url::Url;

use crate::types::{
    StylesheetBlockingStatus, StylesheetImportGraphFetchResult, StylesheetImportNetworkResult,
};

#[derive(Debug, Clone, Default)]
pub struct StylesheetFetchOptions {
    parameters: Arc<StylesheetFetchOptionsData>,
    render_blocking: bool,
    synchronous_data_load: bool,
}

// Scheduling at request admission does not change which response can be reused.
impl PartialEq for StylesheetFetchOptions {
    fn eq(&self, other: &Self) -> bool {
        self.parameters == other.parameters
    }
}

impl Eq for StylesheetFetchOptions {}

impl Hash for StylesheetFetchOptions {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parameters.hash(state);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct StylesheetFetchOptionsData {
    cross_origin: Option<String>,
    referrer_policy: Option<String>,
    document_referrer_policy: Option<String>,
    referrer_url: Option<Url>,
    integrity: Option<String>,
    nonce: Option<String>,
    charset: Option<String>,
    environment_encoding: Option<String>,
    fetch_priority: Option<String>,
    quirks_mode_mime_compatibility: bool,
}

impl StylesheetFetchOptions {
    pub fn from_link_attributes(
        cross_origin: Option<&str>,
        referrer_policy: Option<&str>,
        integrity: Option<&str>,
        nonce: Option<&str>,
        charset: Option<&str>,
        fetch_priority: Option<&str>,
    ) -> Self {
        Self {
            parameters: Arc::new(StylesheetFetchOptionsData {
                cross_origin: normalize_cross_origin(cross_origin),
                referrer_policy: normalize_token(referrer_policy),
                document_referrer_policy: None,
                referrer_url: None,
                // Fetch exposes the original string even when it contains only spaces.
                integrity: integrity
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned),
                nonce: normalize_preserved_value(nonce),
                charset: charset
                    .map(|value| {
                        value
                            .trim_matches(['\t', '\n', '\u{c}', '\r', ' '])
                            .to_ascii_lowercase()
                    })
                    .filter(|value| !value.is_empty()),
                environment_encoding: None,
                fetch_priority: normalize_token(fetch_priority),
                quirks_mode_mime_compatibility: false,
            }),
            render_blocking: false,
            synchronous_data_load: false,
        }
    }

    pub fn with_render_blocking(mut self, render_blocking: bool) -> Self {
        self.render_blocking = render_blocking;
        self
    }

    pub fn render_blocking(&self) -> bool {
        self.render_blocking
    }

    pub fn with_synchronous_data_load(mut self, synchronous_data_load: bool) -> Self {
        self.synchronous_data_load = synchronous_data_load;
        self
    }

    pub fn synchronous_data_load(&self) -> bool {
        self.synchronous_data_load
    }

    pub fn with_quirks_mode_mime_compatibility(mut self, enabled: bool) -> Self {
        Arc::make_mut(&mut self.parameters).quirks_mode_mime_compatibility = enabled;
        self
    }

    pub fn cross_origin(&self) -> Option<&str> {
        self.parameters.cross_origin.as_deref()
    }

    pub fn referrer_policy(&self) -> Option<&str> {
        self.parameters.referrer_policy.as_deref()
    }

    pub fn with_document_referrer_policy(mut self, policy: Option<String>) -> Self {
        Arc::make_mut(&mut self.parameters).document_referrer_policy = policy;
        self
    }

    pub fn document_referrer_policy(&self) -> Option<&str> {
        self.parameters.document_referrer_policy.as_deref()
    }

    /// Requests initiated by an external sheet use that sheet's response URL
    /// and policy, independently of the owning Document's fetch authority.
    pub fn for_import(mut referrer_url: Url, referrer_policy: Option<String>) -> Self {
        referrer_url.set_fragment(None);
        Self {
            parameters: Arc::new(StylesheetFetchOptionsData {
                referrer_url: Some(referrer_url),
                referrer_policy: Some(
                    referrer_policy
                        .filter(|policy| !policy.is_empty())
                        .unwrap_or_else(|| moli_fetch::DEFAULT_REFERRER_POLICY.to_owned()),
                ),
                ..Default::default()
            }),
            render_blocking: false,
            synchronous_data_load: false,
        }
    }

    pub fn referrer_url(&self) -> Option<&Url> {
        self.parameters.referrer_url.as_ref()
    }

    pub fn integrity(&self) -> Option<&str> {
        self.parameters.integrity.as_deref()
    }

    pub fn nonce(&self) -> Option<&str> {
        self.parameters.nonce.as_deref()
    }

    pub fn charset(&self) -> Option<&str> {
        self.parameters.charset.as_deref()
    }

    pub fn with_environment_encoding(mut self, encoding: Option<String>) -> Self {
        Arc::make_mut(&mut self.parameters).environment_encoding = encoding
            .as_deref()
            .and_then(moli_encoding::encoding_for_label)
            .map(|encoding| encoding.name().to_owned());
        self
    }

    pub fn environment_encoding(&self) -> Option<&str> {
        self.parameters.environment_encoding.as_deref()
    }

    pub fn fetch_priority(&self) -> Option<&str> {
        self.parameters.fetch_priority.as_deref()
    }

    pub fn quirks_mode_mime_compatibility(&self) -> bool {
        self.parameters.quirks_mode_mime_compatibility
    }

    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn request_mode_and_credentials(&self) -> (RequestMode, RequestCredentialsMode) {
        match self.cross_origin() {
            None => (RequestMode::NoCors, RequestCredentialsMode::Include),
            Some("use-credentials") => (RequestMode::Cors, RequestCredentialsMode::Include),
            Some(_) => (RequestMode::Cors, RequestCredentialsMode::SameOrigin),
        }
    }

    pub fn resource_key(&self, request_url: Url) -> StylesheetResourceKey {
        StylesheetResourceKey::new(request_url, self)
    }
}

fn normalize_cross_origin(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().eq_ignore_ascii_case("use-credentials") {
        Some("use-credentials".to_owned())
    } else {
        Some("anonymous".to_owned())
    }
}

fn normalize_token(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    (!value.is_empty()).then(|| value.to_ascii_lowercase())
}

fn normalize_preserved_value(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StylesheetResourceKey {
    request_url_without_fragment: Url,
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    referrer_policy: Option<String>,
    document_referrer_policy: Option<String>,
    referrer_url: Option<Url>,
    integrity: Option<String>,
    charset: Option<String>,
    environment_encoding: Option<String>,
    quirks_mode_mime_compatibility: bool,
}

impl StylesheetResourceKey {
    pub fn new(mut request_url: Url, options: &StylesheetFetchOptions) -> Self {
        request_url.set_fragment(None);
        let (request_mode, credentials_mode) = options.request_mode_and_credentials();
        Self {
            request_url_without_fragment: request_url,
            request_mode,
            credentials_mode,
            referrer_policy: options.referrer_policy().map(str::to_owned),
            document_referrer_policy: options.document_referrer_policy().map(str::to_owned),
            referrer_url: options.referrer_url().cloned(),
            integrity: options.integrity().map(str::to_owned),
            charset: options.charset().map(str::to_owned),
            // The default fallback and an explicit UTF-8 environment produce
            // the same CSS source, preserving the ordinary resource identity.
            environment_encoding: options
                .environment_encoding()
                .filter(|encoding| *encoding != "UTF-8")
                .map(str::to_owned),
            quirks_mode_mime_compatibility: options.quirks_mode_mime_compatibility(),
        }
    }

    pub fn request_url(&self) -> &Url {
        &self.request_url_without_fragment
    }

    pub fn request_mode(&self) -> RequestMode {
        self.request_mode
    }

    pub fn credentials_mode(&self) -> RequestCredentialsMode {
        self.credentials_mode
    }
}

#[derive(Debug, Clone)]
pub enum StylesheetPhysicalOutcome {
    Response(Arc<NavigationResponse>),
    NetworkError(Arc<str>),
}

impl StylesheetPhysicalOutcome {
    pub fn as_result(&self) -> Result<NavigationResponse, String> {
        match self {
            Self::Response(response) => Ok(response.as_ref().clone()),
            Self::NetworkError(error) => Err(error.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum StylesheetUsability {
    Ready,
    Failed { reason: Arc<str> },
    IntegrityFailure { reason: Arc<str> },
}

impl StylesheetUsability {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Debug, Clone)]
struct DecodedStylesheet {
    text: Arc<str>,
    encoding: &'static str,
}

#[derive(Debug, Default)]
struct StylesheetDecoding {
    environment_encoding: Option<String>,
    decoded: OnceLock<DecodedStylesheet>,
}

#[derive(Debug, Clone)]
pub struct StylesheetFetchTiming {
    pub started: std::time::Instant,
    pub start_monotonic_millis: f64,
    pub request_mode: RequestMode,
    pub request_origin: String,
    pub web_security_disabled: bool,
    pub initiator_url: Url,
    pub native: moli_fetch::FetchResponseTiming,
}

#[derive(Debug, Clone)]
pub struct StylesheetFetchTerminal {
    completed_at: std::time::Instant,
    service_worker_response_url: Option<Url>,
    physical: StylesheetPhysicalOutcome,
    usability: StylesheetUsability,
    origin_clean: Option<bool>,
    from_service_worker: bool,
    response_filter: Option<moli_fetch::PreloadResponseFilter>,
    consumed_preload_error: bool,
    reused_stylesheet_in_document: bool,
    timing: Option<Arc<StylesheetFetchTiming>>,
    decoding: Arc<StylesheetDecoding>,
}

impl StylesheetFetchTerminal {
    pub fn response(
        response: NavigationResponse,
        usability: StylesheetUsability,
        origin_clean: bool,
    ) -> Self {
        Self {
            physical: StylesheetPhysicalOutcome::Response(Arc::new(response)),
            completed_at: std::time::Instant::now(),
            usability,
            origin_clean: Some(origin_clean),
            from_service_worker: false,
            service_worker_response_url: None,
            response_filter: None,
            consumed_preload_error: false,
            reused_stylesheet_in_document: false,
            timing: None,
            decoding: Arc::default(),
        }
    }

    pub fn ready(response: NavigationResponse, origin_clean: bool) -> Self {
        Self::response(response, StylesheetUsability::Ready, origin_clean)
    }

    pub fn unusable_response(
        response: NavigationResponse,
        origin_clean: bool,
        reason: impl Into<Arc<str>>,
    ) -> Self {
        Self::response(
            response,
            StylesheetUsability::Failed {
                reason: reason.into(),
            },
            origin_clean,
        )
    }

    pub fn network_error(reason: impl Into<Arc<str>>) -> Self {
        let reason = reason.into();
        Self {
            physical: StylesheetPhysicalOutcome::NetworkError(Arc::clone(&reason)),
            completed_at: std::time::Instant::now(),
            usability: StylesheetUsability::Failed { reason },
            origin_clean: None,
            from_service_worker: false,
            service_worker_response_url: None,
            response_filter: None,
            consumed_preload_error: false,
            reused_stylesheet_in_document: false,
            timing: None,
            decoding: Arc::default(),
        }
    }

    pub fn consumed_preload_error(reason: impl Into<Arc<str>>) -> Self {
        Self {
            consumed_preload_error: true,
            ..Self::network_error(reason)
        }
    }

    pub fn is_consumed_preload_error(&self) -> bool {
        self.consumed_preload_error
    }

    pub fn with_reused_stylesheet_in_document(mut self, reused: bool) -> Self {
        self.reused_stylesheet_in_document = reused;
        self
    }

    pub fn records_resource_timing(&self) -> bool {
        !self.reused_stylesheet_in_document && !self.consumed_preload_error
    }

    pub fn with_timing(mut self, timing: StylesheetFetchTiming) -> Self {
        self.timing = Some(Arc::new(timing));
        self
    }

    pub fn timing(&self) -> Option<&StylesheetFetchTiming> {
        self.timing.as_deref()
    }

    pub fn completed_at(&self) -> std::time::Instant {
        self.completed_at
    }

    pub fn with_service_worker_response(
        mut self,
        filter: Option<moli_fetch::PreloadResponseFilter>,
    ) -> Self {
        self.from_service_worker = true;
        self.response_filter = filter;
        self
    }

    pub fn from_service_worker(&self) -> bool {
        self.from_service_worker
    }

    pub fn with_service_worker_response_url(mut self, url: Option<Url>) -> Self {
        self.service_worker_response_url = url;
        self
    }

    pub fn service_worker_response_url(&self) -> Option<&Url> {
        self.service_worker_response_url.as_ref()
    }

    pub fn response_filter(&self) -> Option<&moli_fetch::PreloadResponseFilter> {
        self.response_filter.as_ref()
    }

    pub fn integrity_failure(
        response: NavigationResponse,
        origin_clean: bool,
        reason: impl Into<Arc<str>>,
    ) -> Self {
        Self::response(
            response,
            StylesheetUsability::IntegrityFailure {
                reason: reason.into(),
            },
            origin_clean,
        )
    }

    pub fn physical(&self) -> &StylesheetPhysicalOutcome {
        &self.physical
    }

    pub fn usability(&self) -> &StylesheetUsability {
        &self.usability
    }

    pub fn is_ready(&self) -> bool {
        self.usability.is_ready()
    }

    pub fn failed_integrity(&self) -> bool {
        matches!(self.usability, StylesheetUsability::IntegrityFailure { .. })
    }

    pub fn origin_clean(&self) -> Option<bool> {
        self.origin_clean
    }

    pub fn ready_response(&self) -> Option<&NavigationResponse> {
        if !self.is_ready() {
            return None;
        }
        match &self.physical {
            StylesheetPhysicalOutcome::Response(response) => Some(response),
            StylesheetPhysicalOutcome::NetworkError(_) => None,
        }
    }

    pub fn with_environment_encoding(mut self, encoding: Option<String>) -> Self {
        if self.decoding.environment_encoding != encoding {
            self.decoding = Arc::new(StylesheetDecoding {
                environment_encoding: encoding,
                decoded: OnceLock::new(),
            });
        }
        self
    }

    fn decoded_stylesheet(&self) -> Option<&DecodedStylesheet> {
        let response = self.ready_response()?;
        Some(self.decoding.decoded.get_or_init(|| {
            let protocol_encoding =
                moli_encoding::encoding_from_response_headers(&response.headers)
                    .map(|encoding| encoding.name());
            let (text, encoding) = moli_encoding::decode_css_stylesheet(
                response.body_bytes(),
                protocol_encoding,
                self.decoding.environment_encoding.as_deref(),
            );
            DecodedStylesheet {
                text: text.into(),
                encoding,
            }
        }))
    }

    pub fn stylesheet_text(&self) -> Option<&str> {
        Some(&self.decoded_stylesheet()?.text)
    }

    pub fn stylesheet_encoding(&self) -> Option<&'static str> {
        Some(self.decoded_stylesheet()?.encoding)
    }
}

type StylesheetResponseFuture =
    Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>>;
type StylesheetPublishedCallback = Box<dyn FnOnce(&StylesheetFetchTerminal) + Send + 'static>;

pub(crate) enum PreparedStylesheetResponse {
    Reused(Arc<StylesheetFetchTerminal>),
    Ready(Box<StylesheetFetchTerminal>),
    Pending(StylesheetResponseFuture),
}

/// Prepared before spawning so a preload is discoverable by subsequent consumers.
/// The callback runs after the producer's completion has been queued, preserving
/// its observation order when publishing the response wakes a waiting consumer.
pub struct PreparedStylesheetFetch {
    pub(crate) response: PreparedStylesheetResponse,
    pub(crate) on_published: Option<StylesheetPublishedCallback>,
    pub(crate) render_blocking_timing: Option<ResourceRenderBlockingTiming>,
}

impl PreparedStylesheetFetch {
    pub fn new(response: StylesheetResponseFuture) -> Self {
        Self {
            response: PreparedStylesheetResponse::Pending(response),
            on_published: None,
            render_blocking_timing: None,
        }
    }

    /// Reuse an already observed response without introducing another task or
    /// physical observation. A link can install this sheet during admission.
    pub fn reused(terminal: StylesheetFetchTerminal) -> Self {
        Self {
            response: PreparedStylesheetResponse::Reused(Arc::new(terminal)),
            on_published: None,
            render_blocking_timing: None,
        }
    }

    pub fn resolve_if_ready(mut self) -> Self {
        if let PreparedStylesheetResponse::Pending(response) = &mut self.response
            && let Poll::Ready(terminal) = response
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
        {
            self.response = PreparedStylesheetResponse::Ready(Box::new(terminal));
        }
        self
    }

    pub fn with_render_blocking_timing(mut self, timing: ResourceRenderBlockingTiming) -> Self {
        self.render_blocking_timing = Some(timing);
        self
    }

    pub fn with_published_callback(
        mut self,
        callback: impl FnOnce(&StylesheetFetchTerminal) + Send + 'static,
    ) -> Self {
        self.on_published = Some(Box::new(callback));
        self
    }
}

pub trait StylesheetFetcher: Clone + Send + 'static {
    /// Captures Document defaults before selecting a shared physical resource.
    /// Owner signatures retain their original element attributes.
    fn prepare_stylesheet_fetch_options(
        &self,
        options: StylesheetFetchOptions,
    ) -> StylesheetFetchOptions {
        options
    }

    /// Distinguishes environment-specific responses when a store serves several Documents.
    fn resource_cache_scope(&self) -> u64 {
        0
    }

    /// Controls reuse of a completed resource by a new stylesheet consumer.
    /// In-flight sharing and adoption of an unused preload are independent.
    fn reuse_completed_stylesheets(&self) -> bool {
        true
    }

    /// Let a connected link use an already-ready data response at admission.
    fn should_poll_data_url_on_admission(&self) -> bool {
        false
    }

    /// An owner-specific route can take the completion before it reaches the
    /// store's default publisher.
    fn publish_completion(
        &self,
        completion: crate::StylesheetCompletion,
    ) -> Option<crate::StylesheetCompletion> {
        Some(completion)
    }

    /// A Document preload supplies the preload map. Speculative ordinary
    /// stylesheets remain directly adoptable through this store.
    fn is_document_preload(&self, _url: &Url) -> bool {
        false
    }

    fn resource_timing_initiator_type(&self) -> &'static str {
        "link"
    }

    fn prepare_stylesheet_resource(
        &self,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
    ) -> PreparedStylesheetFetch {
        PreparedStylesheetFetch::new(self.fetch_stylesheet_resource(document_url, url, options))
    }

    fn spawn_stylesheet_task(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>);

    fn fetch_stylesheet_resource(
        &self,
        document_url: Url,
        url: Url,
        options: StylesheetFetchOptions,
    ) -> Pin<Box<dyn Future<Output = StylesheetFetchTerminal> + Send + 'static>>;

    /// Fetches every network resource needed by one stylesheet import graph.
    ///
    /// The default keeps this crate parser-independent and fetches only the
    /// URLs discovered by the caller. A browser renderer can override the
    /// method to parse successful responses and continue through nested
    /// imports while retaining this state machine's exact blocker identity.
    fn fetch_stylesheet_import_graph(
        &self,
        document_url: Url,
        groups: Vec<crate::StylesheetImportRequestGroup>,
        render_blocking: bool,
    ) -> Pin<Box<dyn Future<Output = StylesheetImportGraphFetchResult> + Send + 'static>> {
        let pending = groups
            .into_iter()
            .map(|group| {
                let requests = group.requests.unwrap_or_default();
                let pending = group
                    .urls
                    .into_iter()
                    .map(|url| {
                        requests.get_or_start(url, |url| {
                            let start_monotonic_millis = moli_time::monotonic_epoch_millis();
                            let request = self.fetch_stylesheet_resource(
                                document_url.clone(),
                                url.clone(),
                                StylesheetFetchOptions::default()
                                    .with_render_blocking(render_blocking),
                            );
                            Box::pin(async move {
                                StylesheetImportNetworkResult::new(
                                    url,
                                    start_monotonic_millis,
                                    request.await,
                                )
                                .with_render_blocking(render_blocking)
                            })
                        })
                    })
                    .collect::<Vec<_>>();
                async move { (group.rule, futures_util::future::join_all(pending).await) }
            })
            .collect::<Vec<_>>();
        Box::pin(async move {
            let response_groups = futures_util::future::join_all(pending).await;
            let successful = response_groups
                .iter()
                .flat_map(|(_, results)| results)
                .all(|result| result.terminal().is_ready());
            StylesheetImportGraphFetchResult::from_response_groups(successful, response_groups)
        })
    }
}

/// Identity of one shared stylesheet resource fetch.
///
/// Clones refer to the same fetch object. Ownership decisions must use
/// [`StylesheetFetch::ptr_eq`] or [`StylesheetFetch::identity`], never a URL,
/// counter, or document generation.
#[derive(Clone)]
pub struct StylesheetFetch(Arc<StylesheetFetchRequest>);

/// Immutable lookup identity for an exact [`StylesheetFetch`].
///
/// The value is derived from the allocation address. A lookup table using it
/// must retain a `StylesheetFetch` clone in the corresponding value for as long
/// as the key remains present, preventing allocation-address reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StylesheetFetchIdentity(usize);

#[derive(Debug)]
struct StylesheetFetchRequest {
    resource_cache_scope: u64,
    document_url: Url,
    key: StylesheetResourceKey,
    options: StylesheetFetchOptions,
    start_monotonic_millis: f64,
    transport_finished: AtomicBool,
    started_at: std::time::Instant,
    terminal: OnceLock<Arc<StylesheetFetchTerminal>>,
    resource_timing_initiator_type: &'static str,
    resource_timing_initiator_url: OnceLock<String>,
    render_blocking_timing: ResourceRenderBlockingTiming,
    physical_observation_emitted: AtomicBool,
}

impl StylesheetFetch {
    pub(crate) fn new(
        resource_cache_scope: u64,
        document_url: Url,
        request_url: Url,
        options: StylesheetFetchOptions,
        start_monotonic_millis: f64,
        resource_timing_initiator_type: &'static str,
        render_blocking_timing: Option<ResourceRenderBlockingTiming>,
    ) -> Self {
        let key = options.resource_key(request_url);
        let render_blocking_timing = render_blocking_timing
            .unwrap_or_else(|| ResourceRenderBlockingTiming::new(options.render_blocking()));
        Self(Arc::new(StylesheetFetchRequest {
            resource_cache_scope,
            document_url,
            key,
            render_blocking_timing,
            options,
            start_monotonic_millis,
            transport_finished: AtomicBool::new(false),
            started_at: std::time::Instant::now(),
            terminal: OnceLock::new(),
            resource_timing_initiator_type,
            resource_timing_initiator_url: OnceLock::new(),
            physical_observation_emitted: AtomicBool::new(false),
        }))
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn identity(&self) -> StylesheetFetchIdentity {
        StylesheetFetchIdentity(Arc::as_ptr(&self.0) as usize)
    }

    pub fn document_url(&self) -> &Url {
        &self.0.document_url
    }

    pub fn resource_cache_scope(&self) -> u64 {
        self.0.resource_cache_scope
    }

    /// A link can keep its physical load shareable while its imports are
    /// fetching, even after the root response has been published.
    pub fn mark_transport_pending(&self) {
        self.0.transport_finished.store(false, Ordering::Release);
    }

    pub fn mark_transport_finished(&self) {
        self.0.transport_finished.store(true, Ordering::Release);
    }

    pub(crate) fn transport_is_finished(&self) -> bool {
        self.0.transport_finished.load(Ordering::Acquire)
    }

    /// Attribution belongs to the original fetch, independently of its later
    /// link clients and without changing the resource reuse key.
    pub fn set_resource_timing_initiator_url(&self, url: String) {
        let _ = self.0.resource_timing_initiator_url.set(url);
    }

    pub fn resource_timing_initiator_type(&self) -> &'static str {
        self.0.resource_timing_initiator_type
    }

    pub fn render_blocking(&self) -> bool {
        self.0.render_blocking_timing.is_blocking()
    }

    pub fn render_blocking_timing(&self) -> ResourceRenderBlockingTiming {
        self.0.render_blocking_timing.clone()
    }

    pub(crate) fn note_render_blocking_consumer(&self) {
        self.0.render_blocking_timing.mark_blocking();
    }

    pub fn resource_timing_initiator_url(&self) -> Option<&str> {
        self.0
            .resource_timing_initiator_url
            .get()
            .map(String::as_str)
    }

    pub fn end_monotonic_millis(&self) -> Option<f64> {
        self.0.terminal.get().map(|terminal| {
            self.0.start_monotonic_millis
                + terminal
                    .completed_at
                    .saturating_duration_since(self.0.started_at)
                    .as_secs_f64()
                    * 1000.0
        })
    }

    pub(crate) fn request_url(&self) -> &Url {
        self.0.key.request_url()
    }

    pub fn key(&self) -> &StylesheetResourceKey {
        &self.0.key
    }

    pub fn options(&self) -> &StylesheetFetchOptions {
        &self.0.options
    }

    pub(crate) fn start_monotonic_millis(&self) -> f64 {
        self.0.start_monotonic_millis
    }

    pub(crate) fn status(&self) -> StylesheetBlockingStatus {
        match self.terminal() {
            None => StylesheetBlockingStatus::Pending,
            Some(terminal) if terminal.is_ready() => StylesheetBlockingStatus::Ready,
            Some(_) => StylesheetBlockingStatus::Failed,
        }
    }

    pub fn terminal(&self) -> Option<Arc<StylesheetFetchTerminal>> {
        self.0.terminal.get().cloned()
    }

    pub(crate) fn finish(&self, terminal: Arc<StylesheetFetchTerminal>) -> bool {
        self.0.terminal.set(terminal).is_ok()
    }

    pub(crate) fn claim_physical_observation(&self) -> bool {
        !self
            .0
            .physical_observation_emitted
            .swap(true, Ordering::AcqRel)
    }
}

impl std::fmt::Debug for StylesheetFetch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StylesheetFetch")
            .field("document_url", &self.document_url())
            .field("key", &self.key())
            .field("options", &self.options())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct StylesheetFetchNetworkResult {
    pub fetch: Option<StylesheetFetch>,
    pub blocking_operation: Option<crate::StylesheetBlockingOperation>,
    pub document_url: Url,
    pub request_url: Url,
    pub owner_node_ids: Vec<NodeId>,
    pub start_monotonic_millis: f64,
    pub render_blocking: bool,
    pub terminal: Arc<StylesheetFetchTerminal>,
}

#[cfg(test)]
mod decoding_tests {
    use super::*;

    #[test]
    fn stylesheet_decoding_preserves_physical_bytes_and_isolates_cloned_environments() {
        let url = Url::parse("https://example.test/style.css").unwrap();
        let head = NavigationResponse::from_text_body(url, 200, Vec::new(), String::new()).head();
        let response = NavigationResponse::from_head_and_body(head, "�".to_owned(), vec![0x80]);
        let terminal = StylesheetFetchTerminal::ready(response.clone(), true)
            .with_environment_encoding(Some("windows-1252".to_owned()));
        assert_eq!(terminal.stylesheet_text(), Some("€"));
        assert_eq!(terminal.stylesheet_encoding(), Some("windows-1252"));
        let other = terminal
            .clone()
            .with_environment_encoding(Some("UTF-8".to_owned()));
        assert_eq!(other.stylesheet_text(), Some("�"));
        assert_eq!(terminal.stylesheet_text(), Some("€"));
        assert_eq!(terminal.ready_response().unwrap().body_text(), "�");
        assert_eq!(terminal.ready_response().unwrap().body_bytes(), [0x80]);
        let rejected = StylesheetFetchTerminal::integrity_failure(response, true, "integrity");
        assert!(rejected.stylesheet_text().is_none());
        assert!(rejected.stylesheet_encoding().is_none());
        assert_eq!(
            rejected.physical().as_result().unwrap().body_bytes(),
            [0x80]
        );
    }

    #[test]
    fn stylesheet_resource_identity_distinguishes_legacy_encoding_without_splitting_utf8() {
        let url = Url::parse("https://example.test/style.css").unwrap();
        let default = StylesheetFetchOptions::default();
        assert_eq!(
            default.resource_key(url.clone()),
            default
                .clone()
                .with_environment_encoding(Some("utf8".to_owned()))
                .resource_key(url.clone()),
        );
        assert_ne!(
            default.resource_key(url.clone()),
            default
                .with_environment_encoding(Some("windows-1252".to_owned()))
                .resource_key(url),
        );
        let charset = |label| {
            StylesheetFetchOptions::from_link_attributes(None, None, None, None, Some(label), None)
        };
        assert_eq!(charset(" \tSHIFT_JIS\n").charset(), Some("shift_jis"));
        assert!(
            moli_encoding::encoding_for_label(charset("\u{a0}shift_jis").charset().unwrap())
                .is_none()
        );
    }
}
