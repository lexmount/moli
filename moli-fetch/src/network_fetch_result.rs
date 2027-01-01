use crate::headers::{
    decode_http_header_bytes, parse_http_header_line, parse_http_response_header_line,
};

use std::{fmt, sync::Arc};

use moli_cookie_jar::StoredCookieQueryReport;
use parking_lot::Mutex;
use url::Url;

use crate::{NetworkRequestExtraInfo, RedirectInfo, Request};

const MAX_OBSERVED_EXCHANGES: usize = 32;
const MAX_OBSERVED_HEADER_BLOCK_BYTES: usize = 256 * 1024;

/// Request headers observed after the transport has finalized an HTTP exchange.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkRequestObservation {
    headers: Vec<(String, String)>,
    cookie_report: Option<StoredCookieQueryReport>,
    truncated: bool,
}

impl NetworkRequestObservation {
    pub fn new(headers: Vec<(String, String)>) -> Self {
        Self {
            headers,
            cookie_report: None,
            truncated: false,
        }
    }

    fn from_header_block(data: &[u8], cookie_report: Option<StoredCookieQueryReport>) -> Self {
        let (data, truncated) = bounded_header_data(data);
        Self {
            headers: parse_request_header_block(data),
            cookie_report,
            truncated,
        }
    }

    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    pub fn into_headers(self) -> Vec<(String, String)> {
        self.headers
    }

    pub fn cookie_report(&self) -> Option<&StoredCookieQueryReport> {
        self.cookie_report.as_ref()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

/// Raw response metadata observed before cache revalidation merges are applied.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkResponseObservation {
    connection: Option<Arc<crate::NetworkConnectionInfo>>,
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    truncated: bool,
}

impl NetworkResponseObservation {
    pub fn new(status: u16, headers: Vec<(String, Vec<u8>)>) -> Self {
        Self {
            connection: None,
            status,
            headers,
            truncated: false,
        }
    }

    #[cfg(feature = "tls-observation")]
    pub fn tls(&self) -> Option<&Arc<crate::TlsConnectionInfo>> {
        self.connection.as_ref()?.tls.as_ref()
    }

    pub fn peer(&self) -> Option<std::net::SocketAddr> {
        self.connection.as_ref()?.peer
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn headers(&self) -> &[(String, Vec<u8>)] {
        &self.headers
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

/// Transport observations for one request/response exchange.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkExchangeObservation {
    redirect_hop: usize,
    request: NetworkRequestObservation,
    response: Option<NetworkResponseObservation>,
}

impl NetworkExchangeObservation {
    pub fn new(
        request: NetworkRequestObservation,
        response: Option<NetworkResponseObservation>,
    ) -> Self {
        Self {
            redirect_hop: 0,
            request,
            response,
        }
    }

    /// Associate the exchange with its logical request, including redirects
    /// that were followed without sending a request over the network.
    pub fn with_redirect_hop(mut self, redirect_hop: usize) -> Self {
        self.redirect_hop = redirect_hop;
        self
    }

    pub fn request(&self) -> &NetworkRequestObservation {
        &self.request
    }

    pub fn response(&self) -> Option<&NetworkResponseObservation> {
        self.response.as_ref()
    }
}

/// Ordered transport observations for a fetch, including redirect and auth hops.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NetworkObservationJournal {
    // Snapshots share the retained headers until a later request or
    // response needs to modify them. None is the only empty representation.
    exchanges: Option<Arc<Vec<NetworkExchangeObservation>>>,
    last_discarded_exchange: Option<DiscardedNetworkExchange>,
    terminal_response_is_failed_proxy_connect: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DiscardedNetworkExchange {
    redirect_hop: usize,
    response_observed: bool,
}

impl NetworkObservationJournal {
    pub fn from_exchanges(exchanges: Vec<NetworkExchangeObservation>) -> Self {
        let mut journal = Self::default();
        if exchanges.is_empty() {
            return journal;
        }
        journal.append(Self {
            exchanges: Some(Arc::new(exchanges)),
            last_discarded_exchange: None,
            terminal_response_is_failed_proxy_connect: false,
        });
        journal
    }

    pub fn from_request_observation(observation: NetworkRequestObservation) -> Self {
        Self {
            exchanges: Some(Arc::new(vec![NetworkExchangeObservation::new(
                observation,
                None,
            )])),
            last_discarded_exchange: None,
            terminal_response_is_failed_proxy_connect: false,
        }
    }

    pub fn exchanges(&self) -> &[NetworkExchangeObservation] {
        self.exchanges.as_deref().map_or(&[], Vec::as_slice)
    }

    fn push(&mut self, exchange: NetworkExchangeObservation) {
        match &mut self.exchanges {
            Some(entries) => Arc::make_mut(entries).push(exchange),
            None => self.exchanges = Some(Arc::new(vec![exchange])),
        }
    }

    pub fn exchanges_for_redirect_hop(
        &self,
        redirect_hop: usize,
    ) -> impl DoubleEndedIterator<Item = &NetworkExchangeObservation> + '_ {
        self.exchanges()
            .iter()
            .filter(move |exchange| exchange.redirect_hop == redirect_hop)
    }

    pub fn response_observation_for_redirect_hop(
        &self,
        redirect_hop: usize,
    ) -> Option<&NetworkResponseObservation> {
        // A retained response can precede a discarded retry on the same hop.
        if self.last_discarded_exchange.is_some() {
            return None;
        }
        self.retained_response_for_redirect_hop(redirect_hop)
    }

    /// Report response availability even when the journal ran out of space.
    pub fn has_response_observation_for_redirect_hop(&self, redirect_hop: usize) -> bool {
        if let Some(exchange) = self.last_discarded_exchange
            && exchange.redirect_hop == redirect_hop
        {
            return exchange.response_observed;
        }
        self.retained_response_for_redirect_hop(redirect_hop)
            .is_some()
    }

    fn retained_response_for_redirect_hop(
        &self,
        redirect_hop: usize,
    ) -> Option<&NetworkResponseObservation> {
        self.exchanges_for_redirect_hop(redirect_hop)
            .next_back()
            .and_then(NetworkExchangeObservation::response)
    }

    pub fn final_request_observation(&self) -> Option<&NetworkRequestObservation> {
        self.exchanges()
            .last()
            .map(NetworkExchangeObservation::request)
    }

    pub fn final_response_observation(&self) -> Option<&NetworkResponseObservation> {
        self.exchanges()
            .last()
            .and_then(NetworkExchangeObservation::response)
    }

    pub fn is_empty(&self) -> bool {
        self.exchanges.is_none()
    }

    pub fn truncated(&self) -> bool {
        self.last_discarded_exchange.is_some()
            || self.exchanges().iter().any(|exchange| {
                exchange.request.truncated
                    || exchange
                        .response
                        .as_ref()
                        .is_some_and(|response| response.truncated)
            })
    }

    pub fn terminal_response_is_failed_proxy_connect(&self) -> bool {
        self.terminal_response_is_failed_proxy_connect
    }

    pub fn append(&mut self, mut other: Self) {
        let remaining = MAX_OBSERVED_EXCHANGES.saturating_sub(self.exchanges().len());
        if other.exchanges().len() > remaining && other.last_discarded_exchange.is_none() {
            let last = other.exchanges().last().expect("discarded exchange");
            other.last_discarded_exchange = Some(DiscardedNetworkExchange {
                redirect_hop: last.redirect_hop,
                response_observed: last.response().is_some(),
            });
        }
        self.last_discarded_exchange = other
            .last_discarded_exchange
            .or(self.last_discarded_exchange);
        self.terminal_response_is_failed_proxy_connect =
            other.terminal_response_is_failed_proxy_connect;
        if remaining == 0 {
            return;
        }
        let Some(incoming) = other.exchanges else {
            return;
        };
        if self.exchanges.is_none() && incoming.len() <= remaining {
            self.exchanges = Some(incoming);
            return;
        }
        let entries = self.exchanges.get_or_insert_with(Arc::default);
        let entries = Arc::make_mut(entries);
        match Arc::try_unwrap(incoming) {
            Ok(owned) => entries.extend(owned.into_iter().take(remaining)),
            Err(shared) => entries.extend(shared.iter().take(remaining).cloned()),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct NetworkObservationRecorder {
    state: Arc<Mutex<NetworkObservationRecorderState>>,
}

#[derive(Clone)]
pub(crate) struct NetworkRequestObserver(
    Arc<dyn Fn(Vec<RedirectInfo>, NetworkRequestExtraInfo) + Send + Sync>,
);

impl NetworkRequestObserver {
    pub(crate) fn new(
        observer: impl Fn(Vec<RedirectInfo>, NetworkRequestExtraInfo) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(observer))
    }
}

impl fmt::Debug for NetworkRequestObserver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NetworkRequestObserver")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for NetworkObservationRecorder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.lock();
        formatter
            .debug_struct("NetworkObservationRecorder")
            .field("exchange_count", &state.journal.exchanges().len())
            .field("truncated", &state.journal.truncated())
            .finish()
    }
}

impl NetworkObservationRecorder {
    pub(crate) fn begin_request(
        &self,
        request: &Request,
        cookie_report: Option<StoredCookieQueryReport>,
    ) {
        let mut state = self.state.lock();
        state.current_request_cookie_report = cookie_report;
        state.current_redirect_hop = request.redirect_chain().len();
        state.request_observer = request.network_request_observer().cloned();
        state.redirect_chain = if state.request_observer.is_some() {
            request.redirect_chain().to_vec()
        } else {
            Vec::new()
        };
    }

    pub(crate) fn record_request_header_block(&self, data: &[u8]) {
        let mut state = self.state.lock();
        state.pending_response = None;
        let hop = state.current_redirect_hop;
        if state.journal.exchanges().len() == MAX_OBSERVED_EXCHANGES {
            state.journal.last_discarded_exchange = Some(DiscardedNetworkExchange {
                redirect_hop: hop,
                response_observed: false,
            });
            return;
        }
        let request = NetworkRequestObservation::from_header_block(
            data,
            state.current_request_cookie_report.clone(),
        );
        let notification = if state.last_reported_hop == Some(hop) {
            None
        } else {
            state.request_observer.take().map(|observer| {
                state.last_reported_hop = Some(hop);
                let info = NetworkRequestExtraInfo {
                    headers: request.headers.clone(),
                    cookie_report: request.cookie_report.clone().unwrap_or_default(),
                };
                (observer, std::mem::take(&mut state.redirect_chain), info)
            })
        };
        state
            .journal
            .push(NetworkExchangeObservation::new(request, None).with_redirect_hop(hop));
        drop(state);
        if let Some((observer, redirects, info)) = notification {
            (observer.0)(redirects, info);
        }
    }

    pub(crate) fn record_response_header_line(
        &self,
        data: &[u8],
        connection: Option<&Arc<crate::NetworkConnectionInfo>>,
    ) {
        let mut state = self.state.lock();
        let line = decode_http_header_bytes(data);
        let line = line.trim_end_matches(['\r', '\n']);

        if let Some(status) = parse_status_line(line) {
            state.pending_response = Some(PendingResponseObservation {
                status,
                headers: Vec::new(),
                observed_bytes: data.len(),
                truncated: data.len() > MAX_OBSERVED_HEADER_BLOCK_BYTES,
            });
            return;
        }

        if line.is_empty() {
            let Some(response) = state.pending_response.take() else {
                return;
            };
            if (100..200).contains(&response.status) && response.status != 101 {
                return;
            }
            if let Some(exchange) = &mut state.journal.last_discarded_exchange {
                exchange.response_observed = true;
                return;
            }
            if let Some(entries) = state.journal.exchanges.as_mut()
                && let Some(exchange) = Arc::make_mut(entries)
                    .iter_mut()
                    .rev()
                    .find(|exchange| exchange.response.is_none())
            {
                exchange.response = Some(response.finish(connection.cloned()));
            }
            return;
        }

        if state.journal.last_discarded_exchange.is_some() {
            return;
        }
        let Some(response) = state.pending_response.as_mut() else {
            return;
        };
        response.observed_bytes = response.observed_bytes.saturating_add(data.len());
        if response.observed_bytes > MAX_OBSERVED_HEADER_BLOCK_BYTES {
            response.truncated = true;
            return;
        }
        if let Some(header) = parse_http_response_header_line(data) {
            response.headers.push(header);
        }
    }

    pub(crate) fn record_failed_proxy_connect_terminal(&self) {
        self.state
            .lock()
            .journal
            .terminal_response_is_failed_proxy_connect = true;
    }

    pub(crate) fn snapshot(&self) -> NetworkObservationJournal {
        self.state.lock().journal.clone()
    }
}

#[derive(Default)]
struct NetworkObservationRecorderState {
    journal: NetworkObservationJournal,
    current_request_cookie_report: Option<StoredCookieQueryReport>,
    current_redirect_hop: usize,
    redirect_chain: Vec<RedirectInfo>,
    last_reported_hop: Option<usize>,
    request_observer: Option<NetworkRequestObserver>,
    pending_response: Option<PendingResponseObservation>,
}

struct PendingResponseObservation {
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    observed_bytes: usize,
    truncated: bool,
}

impl PendingResponseObservation {
    fn finish(
        self,
        connection: Option<Arc<crate::NetworkConnectionInfo>>,
    ) -> NetworkResponseObservation {
        NetworkResponseObservation {
            connection,
            status: self.status,
            headers: self.headers,
            truncated: self.truncated,
        }
    }
}

fn bounded_header_data(data: &[u8]) -> (&[u8], bool) {
    if data.len() > MAX_OBSERVED_HEADER_BLOCK_BYTES {
        (&data[..MAX_OBSERVED_HEADER_BLOCK_BYTES], true)
    } else {
        (data, false)
    }
}

fn parse_request_header_block(data: &[u8]) -> Vec<(String, String)> {
    decode_http_header_bytes(data)
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let line = line.trim_end_matches('\r');
            if (index == 0 && is_http_request_line(line)) || line.starts_with(':') {
                return None;
            }
            parse_http_header_line(line)
        })
        .collect()
}

fn is_http_request_line(line: &str) -> bool {
    let mut fields = line.split_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    !method.is_empty()
        && method
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        && !target.is_empty()
        && version.starts_with("HTTP/")
}

fn parse_status_line(line: &str) -> Option<u16> {
    line.strip_prefix("HTTP/")?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Machine-readable context attached to a network fetch error.
///
/// The underlying cause remains owned by [`anyhow::Error`]. This context only
/// carries the transport and request state needed by browser-facing protocol
/// consumers when a transfer fails before response metadata is available.
pub struct NetworkFetchFailureContext {
    observation_journal: NetworkObservationJournal,
    network_error_text: &'static str,
    reason: String,
    request_context: Option<NetworkFetchFailureRequestContext>,
}

/// Request and redirect state owned by the fetch runtime when a transfer fails.
///
/// This remains separate from the raw transport observation journal: the
/// journal records what libcurl put on the wire, while this context records the
/// browser-facing request chain that selected those exchanges.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkFetchFailureRequestContext {
    current_url: Url,
    request_method: String,
    request_body: Option<crate::RequestBody>,
    request_headers: crate::RequestHeaders,
    redirect_chain: Vec<RedirectInfo>,
}

impl NetworkFetchFailureRequestContext {
    pub(crate) fn new(
        current_url: Url,
        request_method: String,
        request_body: Option<crate::RequestBody>,
        request_headers: crate::RequestHeaders,
        redirect_chain: Vec<RedirectInfo>,
    ) -> Self {
        Self {
            current_url,
            request_method,
            request_body,
            request_headers,
            redirect_chain,
        }
    }

    pub fn current_url(&self) -> &Url {
        &self.current_url
    }

    pub fn request_method(&self) -> &str {
        &self.request_method
    }

    pub fn request_body(&self) -> Option<&crate::RequestBody> {
        self.request_body.as_ref()
    }

    pub fn request_headers(&self) -> &crate::RequestHeaders {
        &self.request_headers
    }

    pub fn redirect_chain(&self) -> &[RedirectInfo] {
        &self.redirect_chain
    }
}

impl NetworkFetchFailureContext {
    pub(crate) fn attach(
        source: anyhow::Error,
        observation_journal: NetworkObservationJournal,
    ) -> anyhow::Error {
        let network_error_text = crate::error::browser_network_error_text(&source);
        let reason = format!("{source:#}");
        source.context(Self {
            observation_journal,
            network_error_text,
            reason,
            request_context: None,
        })
    }

    pub(crate) fn attach_with_request_context(
        source: anyhow::Error,
        observation_journal: NetworkObservationJournal,
        request_context: NetworkFetchFailureRequestContext,
    ) -> anyhow::Error {
        let network_error_text = crate::error::browser_network_error_text(&source);
        let reason = format!("{source:#}");
        source.context(Self {
            observation_journal,
            network_error_text,
            reason,
            request_context: Some(request_context),
        })
    }

    pub fn observation_journal(&self) -> &NetworkObservationJournal {
        &self.observation_journal
    }

    pub fn prepend_observation_journal(&mut self, mut prior: NetworkObservationJournal) {
        prior.append(std::mem::take(&mut self.observation_journal));
        self.observation_journal = prior;
    }

    pub fn network_error_text(&self) -> &'static str {
        self.network_error_text
    }

    /// Returns the human-readable transport or policy error chain captured
    /// before this machine-readable context was attached, including the
    /// underlying curl error code and detailed error buffer when available.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn request_context(&self) -> Option<&NetworkFetchFailureRequestContext> {
        self.request_context.as_ref()
    }
}

impl fmt::Display for NetworkFetchFailureContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.request_context {
            Some(request_context) => {
                write!(
                    formatter,
                    "failed to fetch `{}`",
                    request_context.current_url
                )
            }
            None => formatter.write_str("network fetch failed"),
        }
    }
}

impl fmt::Debug for NetworkFetchFailureContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("NetworkFetchFailureContext");
        debug
            .field(
                "observed_exchange_count",
                &self.observation_journal.exchanges().len(),
            )
            .field("network_error_text", &self.network_error_text);
        if let Some(request_context) = &self.request_context {
            debug
                .field("current_url", &request_context.current_url)
                .field("request_method", &request_context.request_method)
                .field("has_request_body", &request_context.request_body.is_some())
                .field(
                    "request_header_count",
                    &request_context.request_headers.len(),
                )
                .field("redirect_count", &request_context.redirect_chain.len());
        }
        debug.finish()
    }
}

/// The response and independent per-exchange observations produced by one fetch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkFetchResult<R> {
    response: R,
    observation_journal: NetworkObservationJournal,
}

impl<R> NetworkFetchResult<R> {
    pub fn new(response: R, request_observation: Option<NetworkRequestObservation>) -> Self {
        let observation_journal = request_observation
            .map(NetworkObservationJournal::from_request_observation)
            .unwrap_or_default();
        Self::with_observation_journal(response, observation_journal)
    }

    pub fn with_observation_journal(
        response: R,
        observation_journal: NetworkObservationJournal,
    ) -> Self {
        Self {
            response,
            observation_journal,
        }
    }

    pub fn without_request_observation(response: R) -> Self {
        Self::with_observation_journal(response, NetworkObservationJournal::default())
    }

    pub fn response(&self) -> &R {
        &self.response
    }

    pub fn response_mut(&mut self) -> &mut R {
        &mut self.response
    }

    pub fn request_observation(&self) -> Option<&NetworkRequestObservation> {
        self.observation_journal.final_request_observation()
    }

    pub fn observation_journal(&self) -> &NetworkObservationJournal {
        &self.observation_journal
    }

    pub fn into_response(self) -> R {
        self.response
    }

    pub fn into_parts(self) -> (R, Option<NetworkRequestObservation>) {
        let final_request_observation = self
            .observation_journal
            .final_request_observation()
            .cloned();
        (self.response, final_request_observation)
    }

    pub fn into_parts_with_observation_journal(self) -> (R, NetworkObservationJournal) {
        (self.response, self.observation_journal)
    }

    pub fn map_response<T>(self, map: impl FnOnce(R) -> T) -> NetworkFetchResult<T> {
        let (response, observation_journal) = self.into_parts_with_observation_journal();
        NetworkFetchResult::with_observation_journal(map(response), observation_journal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_failure_reason_preserves_curl_code_and_details() {
        for (code, detail, network_error_text) in [
            (
                curl_sys::CURLE_ABORTED_BY_CALLBACK,
                "transfer cancelled",
                crate::NET_ERR_ABORTED_ERROR_TEXT,
            ),
            (
                curl_sys::CURLE_PEER_FAILED_VERIFICATION,
                "SSL certificate problem: unable to get local issuer certificate",
                "net::ERR_CERT_AUTHORITY_INVALID",
            ),
            (
                curl_sys::CURLE_COULDNT_RESOLVE_HOST,
                "Could not resolve host: example.test",
                "net::ERR_NAME_NOT_RESOLVED",
            ),
            (
                curl_sys::CURLE_COULDNT_CONNECT,
                "Failed to connect to example.test: Connection refused",
                "net::ERR_CONNECTION_REFUSED",
            ),
        ] {
            for with_request_context in [false, true] {
                let mut curl_error = curl::Error::new(code);
                curl_error.set_extra(detail.to_owned());
                let source = anyhow::Error::new(curl_error).context("curl request failed");
                let journal = NetworkObservationJournal::default();
                let error = if with_request_context {
                    NetworkFetchFailureContext::attach_with_request_context(
                        source,
                        journal,
                        NetworkFetchFailureRequestContext::new(
                            Url::parse("https://example.test/").unwrap(),
                            "GET".to_owned(),
                            None,
                            Vec::new().into(),
                            Vec::new(),
                        ),
                    )
                } else {
                    NetworkFetchFailureContext::attach(source, journal)
                };
                let failure = error.downcast_ref::<NetworkFetchFailureContext>().unwrap();
                let reason = failure.reason();
                assert!(reason.starts_with("curl request failed: "), "{reason}");
                assert!(reason.contains(&format!("[{code}]")), "{reason}");
                assert!(reason.contains(detail), "{reason}");
                assert_eq!(failure.network_error_text(), network_error_text);
                assert_eq!(error.downcast_ref::<curl::Error>().unwrap().code(), code);
            }
        }
    }

    #[test]
    fn network_fetch_failure_context_preserves_source_without_repeating_it() {
        let source = std::io::Error::other("transport failure sentinel");
        let error = NetworkFetchFailureContext::attach_with_request_context(
            anyhow::Error::new(source),
            NetworkObservationJournal::default(),
            NetworkFetchFailureRequestContext::new(
                Url::parse("http://localhost/").expect("test URL should parse"),
                "GET".to_owned(),
                None,
                Vec::new().into(),
                Vec::new(),
            ),
        )
        .context("outer failure sentinel");

        let report = format!("{error:?}");

        assert!(
            report.contains("failed to fetch `http://localhost/`"),
            "{report}"
        );
        assert_eq!(report.matches("transport failure sentinel").count(), 1);
        assert!(error.downcast_ref::<NetworkFetchFailureContext>().is_some());
        assert_eq!(
            error
                .downcast_ref::<NetworkFetchFailureContext>()
                .map(NetworkFetchFailureContext::reason),
            Some("transport failure sentinel")
        );
        assert!(error.downcast_ref::<std::io::Error>().is_some());
    }

    #[test]
    fn network_fetch_failure_debug_redacts_request_values() {
        let failure = NetworkFetchFailureContext {
            observation_journal: NetworkObservationJournal::default(),
            network_error_text: "net::ERR_FAILED",
            reason: "transport rejected secret values".to_owned(),
            request_context: Some(NetworkFetchFailureRequestContext::new(
                Url::parse("https://example.test/").expect("test URL should parse"),
                "POST".to_owned(),
                Some(bytes::Bytes::from_static(b"secret request body").into()),
                vec![("Authorization".to_owned(), "secret token".to_owned())].into(),
                Vec::new(),
            )),
        };

        let report = format!("{failure:?}");

        assert!(!report.contains("secret request body"), "{report}");
        assert!(!report.contains("secret token"), "{report}");
        assert!(
            !report.contains("transport rejected secret values"),
            "{report}"
        );
        assert!(report.contains("has_request_body: true"), "{report}");
        assert!(report.contains("request_header_count: 1"), "{report}");
    }

    #[test]
    fn snapshots_keep_their_own_response_and_hop_boundaries() {
        let recorder = NetworkObservationRecorder::default();
        recorder.record_request_header_block(b"GET /a HTTP/1.1\r\nHost: example.test\r\n\r\n");
        let before_response = recorder.snapshot();
        recorder.record_response_header_line(b"HTTP/1.1 302 Found\r\n", None);
        recorder.record_response_header_line(b"Location: /b\r\n", None);
        recorder.record_response_header_line(b"\r\n", None);
        let after_response = recorder.snapshot();
        recorder.record_request_header_block(b"GET /b HTTP/1.1\r\nHost: example.test\r\n\r\n");
        let next_request = recorder.snapshot();

        assert_eq!(before_response.exchanges().len(), 1);
        assert!(before_response.final_response_observation().is_none());
        assert_eq!(after_response.exchanges().len(), 1);
        assert_eq!(
            after_response
                .final_response_observation()
                .unwrap()
                .status(),
            302
        );
        assert_eq!(next_request.exchanges().len(), 2);
        assert!(next_request.final_response_observation().is_none());
        assert_eq!(&next_request.exchanges()[..1], after_response.exchanges());
        assert_eq!(
            before_response.final_request_observation(),
            after_response.final_request_observation()
        );
    }

    #[test]
    fn appending_snapshot_keeps_prior_hops_and_bounds_new_entries() {
        let recorder = NetworkObservationRecorder::default();
        recorder.record_request_header_block(b"GET /one HTTP/1.1\r\nHost: test\r\n\r\n");
        let one = recorder.snapshot();
        let mut journal = NetworkObservationJournal::default();
        journal.append(one.clone());
        assert_eq!(journal, one);
        assert!(std::ptr::eq(journal.exchanges(), one.exchanges()));

        let mut full = NetworkObservationJournal::from_exchanges(vec![
            one.exchanges()[0].clone();
            MAX_OBSERVED_EXCHANGES
        ]);
        let saved = full.clone();
        journal.append(full.clone());
        assert!(journal.truncated());
        assert_eq!(journal.exchanges().len(), MAX_OBSERVED_EXCHANGES);
        assert_eq!(one.exchanges().len(), 1);
        assert_eq!(saved, full);
        full.append(one);
        assert!(full.truncated());
        assert!(!saved.truncated());
        assert_eq!(full.exchanges(), saved.exchanges());
        assert_eq!(
            NetworkObservationJournal::default(),
            NetworkObservationJournal::from_exchanges(Vec::new())
        );
    }

    #[test]
    fn recorder_preserves_redirect_exchange_order_and_raw_response_status() {
        let recorder = NetworkObservationRecorder::default();
        recorder.record_request_header_block(
            b"GET /start HTTP/1.1\r\nHost: example.test\r\nAccept-Encoding: gzip\r\n\r\n",
        );
        let connection = std::sync::Arc::new(crate::NetworkConnectionInfo {
            peer: Some("127.0.0.1:8080".parse().unwrap()),
            ..Default::default()
        });
        recorder.record_response_header_line(b"HTTP/1.1 302 Found\r\n", Some(&connection));
        recorder.record_response_header_line(b"Location: /final\r\n", Some(&connection));
        recorder.record_response_header_line(b"\r\n", Some(&connection));
        recorder.record_request_header_block(
            b"GET /final HTTP/1.1\r\nHost: example.test\r\nIf-None-Match: \"v1\"\r\n\r\n",
        );
        let connection = std::sync::Arc::new(crate::NetworkConnectionInfo {
            peer: Some("[::1]:8081".parse().unwrap()),
            ..Default::default()
        });
        recorder.record_response_header_line(b"HTTP/1.1 304 Not Modified\r\n", Some(&connection));
        recorder.record_response_header_line(b"ETag: \"v1\"\r\n", Some(&connection));
        recorder.record_response_header_line(b"\r\n", Some(&connection));

        let journal = recorder.snapshot();
        assert_eq!(journal.exchanges().len(), 2);
        assert_eq!(
            journal.exchanges()[0].response().unwrap().peer(),
            Some("127.0.0.1:8080".parse().unwrap())
        );
        assert_eq!(
            journal.final_response_observation().unwrap().peer(),
            Some("[::1]:8081".parse().unwrap())
        );
        assert_eq!(
            journal.exchanges()[0].request().headers(),
            [
                ("Host".to_owned(), "example.test".to_owned()),
                ("Accept-Encoding".to_owned(), "gzip".to_owned()),
            ]
        );
        assert_eq!(
            journal.exchanges()[0]
                .response()
                .expect("redirect response")
                .status(),
            302
        );
        assert_eq!(
            journal
                .final_request_observation()
                .expect("final request")
                .headers(),
            [
                ("Host".to_owned(), "example.test".to_owned()),
                ("If-None-Match".to_owned(), "\"v1\"".to_owned()),
            ]
        );
        assert_eq!(
            journal
                .final_response_observation()
                .expect("final response")
                .status(),
            304
        );
    }

    #[test]
    fn response_mapping_preserves_observation_journal() {
        let result = NetworkFetchResult::with_observation_journal(
            "streaming",
            NetworkObservationJournal::from_request_observation(NetworkRequestObservation::new(
                vec![("Accept".to_owned(), "text/html".to_owned())],
            )),
        );

        let result = result.map_response(|_| "materialized");

        assert_eq!(result.response(), &"materialized");
        assert_eq!(
            result
                .request_observation()
                .expect("request observation")
                .headers(),
            [("Accept".to_owned(), "text/html".to_owned())]
        );
    }

    #[test]
    fn recorder_bounds_exchange_count() {
        let recorder = NetworkObservationRecorder::default();
        for index in 0..=MAX_OBSERVED_EXCHANGES {
            recorder.record_request_header_block(
                format!("GET /{index} HTTP/1.1\r\nHost: example.test\r\n\r\n").as_bytes(),
            );
        }
        recorder.record_response_header_line(b"HTTP/1.1 200 OK\r\n", None);
        recorder.record_response_header_line(b"Content-Length: 0\r\n", None);
        recorder.record_response_header_line(b"\r\n", None);

        let journal = recorder.snapshot();
        assert_eq!(journal.exchanges().len(), MAX_OBSERVED_EXCHANGES);
        assert!(journal.truncated());
        assert!(journal.exchanges().last().unwrap().response().is_none());
        assert!(journal.has_response_observation_for_redirect_hop(0));
        assert!(journal.response_observation_for_redirect_hop(0).is_none());
        assert!(!journal.has_response_observation_for_redirect_hop(1));
    }

    #[test]
    fn recorder_bounds_each_header_block() {
        let recorder = NetworkObservationRecorder::default();
        let mut request = b"GET / HTTP/1.1\r\nX-Large: ".to_vec();
        request.resize(MAX_OBSERVED_HEADER_BLOCK_BYTES + 1, b'a');
        recorder.record_request_header_block(&request);

        let journal = recorder.snapshot();
        let request = journal
            .final_request_observation()
            .expect("request observation");
        assert!(request.truncated());
        assert!(journal.truncated());
    }

    #[test]
    fn recorder_skips_absolute_form_proxy_request_line() {
        let recorder = NetworkObservationRecorder::default();
        recorder.record_request_header_block(
            b"GET http://example.test/proxy HTTP/1.1\r\nHost: example.test\r\nProxy-Connection: Keep-Alive\r\n\r\n",
        );

        let headers = recorder
            .snapshot()
            .final_request_observation()
            .expect("request observation")
            .headers()
            .to_vec();
        assert_eq!(
            headers,
            [
                ("Host".to_owned(), "example.test".to_owned()),
                ("Proxy-Connection".to_owned(), "Keep-Alive".to_owned()),
            ]
        );
    }

    #[test]
    fn journal_append_takes_terminal_provenance_from_latest_result() {
        let recorder = NetworkObservationRecorder::default();
        recorder.record_failed_proxy_connect_terminal();
        let failed_connect = recorder.snapshot();

        let mut followed_by_target_response = failed_connect.clone();
        followed_by_target_response.append(NetworkObservationJournal::default());
        assert!(!followed_by_target_response.terminal_response_is_failed_proxy_connect());

        let mut followed_by_connect_failure = NetworkObservationJournal::default();
        followed_by_connect_failure.append(failed_connect);
        assert!(followed_by_connect_failure.terminal_response_is_failed_proxy_connect());
    }
}
