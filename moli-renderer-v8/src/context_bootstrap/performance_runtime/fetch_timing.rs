use super::{ResourceConnectionTiming, ResourcePerformanceEntry};
use crate::types::AsyncSubresourceFetchResponseFilter;
use moli_fetch::{FetchResponseMetadata, ResponseCacheState, ResponseHead};
use moli_url::WebOrigin;
use std::time::Instant;
use url::Url;

/// Request-time metadata, independent of the callback or Realm that happens to
/// be active when the body finishes. This must not retain any V8 objects.
#[derive(Clone, Debug)]
pub(crate) struct FetchResourceTiming {
    initiator_type: &'static str,
    started: std::time::Instant,
    start_monotonic_millis: f64,
    response_timing: std::cell::RefCell<Option<Box<FetchResourceResponseTiming>>>,
    initiator_url: String,
}

#[derive(Clone, Debug, Default)]
struct FetchResourceResponseTiming {
    native: Option<moli_fetch::FetchResponseTiming>,
    service_worker: Option<moli_fetch::FetchResponseTiming>,
    request_start: Option<f64>,
    body_sizes: Option<moli_fetch::FetchResponseBodySizes>,
    final_headers_start: Option<f64>,
    first_interim_start: Option<f64>,
    end: Option<f64>,
    aborted: Option<bool>,
}

impl FetchResourceTiming {
    pub(crate) fn capture(scope: &mut v8::PinScope<'_, '_>, origin: &WebOrigin) -> Self {
        Self::capture_for_initiator_type(scope, origin, "fetch")
    }

    pub(crate) fn capture_for_initiator_type(
        scope: &mut v8::PinScope<'_, '_>,
        origin: &WebOrigin,
        initiator_type: &'static str,
    ) -> Self {
        Self::from_captured_initiator(
            initiator_type,
            crate::resource_initiator::current_url(scope, origin),
        )
    }

    pub(crate) fn from_captured_initiator(
        initiator_type: &'static str,
        initiator_url: String,
    ) -> Self {
        Self {
            initiator_type,
            started: std::time::Instant::now(),
            start_monotonic_millis: moli_time::monotonic_epoch_millis(),
            response_timing: Default::default(),
            initiator_url,
        }
    }

    pub(crate) fn clear_initiator(&mut self) {
        self.initiator_url.clear();
    }

    pub(crate) fn response_aborted(&self, transfer_complete: bool) {
        self.response_timing
            .borrow_mut()
            .get_or_insert_with(Default::default)
            .aborted = Some(transfer_complete);
    }

    fn now(&self) -> f64 {
        self.start_monotonic_millis + self.started.elapsed().as_secs_f64() * 1000.0
    }

    pub(crate) fn response_started(&self) {
        *self.response_timing.borrow_mut() = Some(Box::new(FetchResourceResponseTiming {
            final_headers_start: Some(self.now()),
            ..Default::default()
        }));
    }

    /// Use the transport's header boundary even when Worker JS delayed delivery.
    pub(crate) fn response_started_at(&self, start: Option<std::time::Instant>) {
        let service_worker = self
            .response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.service_worker);
        *self.response_timing.borrow_mut() = Some(Box::new(FetchResourceResponseTiming {
            final_headers_start: start.map(|instant| self.unix_millis(instant)),
            service_worker,
            ..Default::default()
        }));
    }

    pub(crate) fn completed_at(
        &self,
        mut entry: ResourcePerformanceEntry,
        end: std::time::Instant,
    ) -> ResourcePerformanceEntry {
        entry.end_monotonic_millis = Some(self.unix_millis(end));
        entry
    }

    fn unix_millis(&self, instant: std::time::Instant) -> f64 {
        self.start_monotonic_millis
            + instant
                .saturating_duration_since(self.started)
                .as_secs_f64()
                * 1000.0
    }

    pub(crate) fn observe_service_worker_timing(&self, native: moli_fetch::FetchResponseTiming) {
        if native.service_worker_started_at().is_some()
            || native
                .service_worker_router()
                .evaluation_started_at
                .is_some()
        {
            self.response_timing
                .borrow_mut()
                .get_or_insert_with(Default::default)
                .service_worker = Some(native);
        }
    }

    pub(crate) fn observe_native_timing(&self, native: moli_fetch::FetchResponseTiming) {
        let request_start = native
            .request_started_at()
            .map(|value| self.unix_millis(value));
        let final_start = native
            .response_started_at()
            .map(|value| self.unix_millis(value));
        let first_interim = native
            .first_interim_response_started_at()
            .map(|value| self.unix_millis(value));
        let end = native
            .response_end_at()
            .map(|value| self.unix_millis(value));
        if request_start.is_none()
            && final_start.is_none()
            && first_interim.is_none()
            && end.is_none()
            && native.body_sizes().is_none()
            && native.fetch_started_at().is_none()
            && native.service_worker_started_at().is_none()
            && native
                .service_worker_router()
                .evaluation_started_at
                .is_none()
        {
            return;
        }
        let mut response_timing = self.response_timing.borrow_mut();
        let timing = response_timing.get_or_insert_with(Default::default);
        timing.native = Some(native);
        timing.request_start = request_start;
        timing.body_sizes = native.body_sizes();
        if final_start.is_some() {
            timing.final_headers_start = final_start;
            timing.first_interim_start = first_interim;
        }
        if end.is_some() {
            timing.end = end;
        }
    }

    fn end(&self) -> f64 {
        self.response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.end)
            .unwrap_or_else(|| self.now())
    }

    /// Worker root fetches belong to the outside settings object, including
    /// responses rejected by the subsequent HTTP status or MIME checks.
    pub(crate) fn complete_worker_script_fetch(
        self,
        name: &Url,
        origin: &WebOrigin,
        response: Option<(&ResponseHead, usize)>,
        native: moli_fetch::FetchResponseTiming,
        completed: Instant,
        web_security_disabled: bool,
    ) -> ResourcePerformanceEntry {
        self.observe_native_timing(native);
        let entry = match response {
            Some((head, body_size)) => {
                let filter = crate::network_host::FetchResponseRequest {
                    method: "GET",
                    mode: moli_fetch::RequestMode::SameOrigin,
                    redirect_mode: moli_fetch::RequestRedirectMode::Follow,
                }
                .network_response_filter(
                    origin,
                    head,
                    moli_fetch::RequestCredentialsMode::SameOrigin,
                    web_security_disabled,
                );
                self.completed_for_request(
                    name,
                    origin,
                    moli_fetch::RequestMode::SameOrigin,
                    head,
                    body_size,
                    Some(&filter),
                    web_security_disabled,
                )
            }
            None => self.failed(name),
        };
        self.completed_at(entry, native.response_end_at().unwrap_or(completed))
    }

    /// Native producers without an earlier response snapshot capture it here.
    pub(crate) fn completed_for_request(
        &self,
        url: &Url,
        origin: &WebOrigin,
        mode: moli_fetch::RequestMode,
        head: &ResponseHead,
        body_size: usize,
        delivery: Option<&AsyncSubresourceFetchResponseFilter>,
        web_security_disabled: bool,
    ) -> ResourcePerformanceEntry {
        let metadata = crate::network_host::fetch_response_metadata(
            origin,
            head,
            mode,
            delivery,
            web_security_disabled,
        );
        self.completed(url, head, body_size, &metadata, delivery)
    }

    pub(crate) fn completed(
        &self,
        url: &Url,
        head: &ResponseHead,
        body_size: usize,
        metadata: &FetchResponseMetadata,
        delivery: Option<&AsyncSubresourceFetchResponseFilter>,
    ) -> ResourcePerformanceEntry {
        let readable = metadata.response_type.is_readable();
        let service_worker_response =
            delivery.is_some_and(|delivery| delivery.service_worker_metadata().is_some());
        let mut entry = ResourcePerformanceEntry::from_streaming_network_response(
            url.as_str(),
            self.initiator_type,
            Some(self.start_monotonic_millis),
            head,
            body_size,
        );
        // CORS controls response metadata, script attribution and body sizes.
        // TAO additionally controls connection timing and transfer visibility.
        if readable
            && !service_worker_response
            && head.cache_state == ResponseCacheState::None
            && !head.preload_state.from_service_worker()
        {
            entry.initiator_url.clone_from(&self.initiator_url);
        }
        self.apply_native_body_sizes(&mut entry, head);
        entry.apply_response_body_visibility(readable);
        if service_worker_response {
            // Bytes delivered by a Service Worker are not a network transfer
            // to this global, even when respondWith forwards a fetched body.
            entry.delivery_type.clear();
            entry.transfer_size = 0.0;
        }
        entry.end_monotonic_millis = Some(self.end());
        if metadata.timing_allow_passed {
            self.apply_response_timing(&mut entry, head, service_worker_response);
        } else {
            entry.delivery_type.clear();
            entry.transfer_size = 0.0;
        }
        if let Some(complete) = self
            .response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.aborted)
        {
            entry.mark_aborted(complete);
        }
        entry
    }

    /// Project the original transfer's clock for a buffered image, which can
    /// attach to a preload that started before the element requested it.
    pub(crate) fn apply_buffered_network_timing(
        entry: &mut ResourcePerformanceEntry,
        initiator_type: &'static str,
        head: &ResponseHead,
        native: moli_fetch::FetchResponseTiming,
    ) {
        let Some(started) = native.first_fetch_started_at() else {
            return;
        };
        let start = moli_time::monotonic_epoch_millis() - started.elapsed().as_secs_f64() * 1000.0;
        let timing = Self::from_start(initiator_type, started, start);
        timing.observe_native_timing(native);
        entry.start_monotonic_millis = Some(start);
        entry.end_monotonic_millis = Some(timing.end());
        timing.apply_response_timing(entry, head, false);
    }

    fn apply_response_timing(
        &self,
        entry: &mut ResourcePerformanceEntry,
        head: &ResponseHead,
        service_worker_response: bool,
    ) {
        self.apply_service_worker_timing(entry);
        if service_worker_response {
            entry.connection_timing = Some(ResourceConnectionTiming::at(
                entry
                    .fetch_start_monotonic_millis
                    .unwrap_or(self.start_monotonic_millis),
                false,
            ));
        } else {
            self.apply_connection_timing(
                entry,
                head.final_url.scheme() == "https",
                head.redirect_chain
                    .iter()
                    .any(|hop| !hop.source.is_internal()),
                head.cache_state,
            );
        }

        if let Some(timing) = self.response_timing.borrow().as_ref() {
            entry.request_start_monotonic_millis = timing.request_start.or_else(|| {
                (head.cache_state == ResponseCacheState::Local).then_some(
                    entry
                        .fetch_start_monotonic_millis
                        .unwrap_or(self.start_monotonic_millis),
                )
            });
            entry.final_response_headers_start_monotonic_millis = timing.final_headers_start;
            entry.first_interim_response_start_monotonic_millis = timing.first_interim_start;
            entry.response_start_monotonic_millis =
                timing.first_interim_start.or(timing.final_headers_start);
        }
        entry.next_hop_protocol = head
            .network_metadata
            .negotiated_http_version
            .filter(|_| head.cache_state != ResponseCacheState::Local)
            .map(|version| version.protocol_name().to_owned())
            .unwrap_or_default();
    }

    fn apply_native_body_sizes(&self, entry: &mut ResourcePerformanceEntry, head: &ResponseHead) {
        if let Some(sizes) = self
            .response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.body_sizes)
        {
            entry.encoded_body_size = sizes.encoded as f64;
            entry.decoded_body_size = sizes.decoded as f64;
            entry.transfer_size = match head.cache_state {
                ResponseCacheState::Local => 0.0,
                ResponseCacheState::Validated => 300.0,
                ResponseCacheState::None => entry.encoded_body_size + 300.0,
            };
            entry.content_encoding = if sizes.encoded > 0 {
                moli_fetch::resource_timing_content_encoding(&head.headers).to_owned()
            } else {
                String::new()
            };
        }
    }

    pub(crate) fn from_start(
        initiator_type: &'static str,
        started: Instant,
        start_monotonic_millis: f64,
    ) -> Self {
        Self {
            initiator_type,
            started,
            start_monotonic_millis,
            response_timing: Default::default(),
            initiator_url: String::new(),
        }
    }

    fn apply_service_worker_timing(&self, entry: &mut ResourcePerformanceEntry) {
        let Some(native) = self
            .response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.service_worker.or(timing.native))
        else {
            return;
        };
        let router = native.service_worker_router();
        if native.service_worker_started_at().is_none() && router.evaluation_started_at.is_none() {
            return;
        }
        let worker_start = match (router.matched_source, router.final_source) {
            (
                Some(moli_fetch::ServiceWorkerRouterSource::Cache),
                Some(moli_fetch::ServiceWorkerRouterSource::Cache),
            )
            | (Some(moli_fetch::ServiceWorkerRouterSource::RaceNetworkAndFetchHandler), Some(_))
            | (
                Some(moli_fetch::ServiceWorkerRouterSource::FetchEvent),
                Some(moli_fetch::ServiceWorkerRouterSource::FetchEvent),
            ) => router.evaluation_started_at,
            (Some(_), Some(moli_fetch::ServiceWorkerRouterSource::Network)) => None,
            _ => native.service_worker_started_at(),
        };
        entry.service_worker = Some(Box::new(super::ResourceServiceWorkerTiming {
            worker_start: worker_start.map(|value| self.unix_millis(value)),
            router_evaluation_start: router
                .evaluation_started_at
                .map(|value| self.unix_millis(value)),
            cache_lookup_start: router
                .cache_lookup_started_at
                .map(|value| self.unix_millis(value)),
            matched_source: router
                .matched_source
                .map_or("", moli_fetch::ServiceWorkerRouterSource::as_str),
            final_source: router
                .final_source
                .map_or("", moli_fetch::ServiceWorkerRouterSource::as_str),
        }));
        if router.final_source == Some(moli_fetch::ServiceWorkerRouterSource::Cache) {
            entry.delivery_type = "cache-storage".to_owned();
            entry.transfer_size = 0.0;
        }
    }

    pub(crate) fn timing_allowed(origin: &WebOrigin, head: &ResponseHead) -> bool {
        head.timing_allow_passed(origin)
    }

    fn apply_connection_timing(
        &self,
        entry: &mut ResourcePerformanceEntry,
        secure: bool,
        redirected: bool,
        cache_state: ResponseCacheState,
    ) {
        let native = self
            .response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.native);
        let fetch_start = if redirected {
            native
                .and_then(|timing| timing.fetch_started_at())
                .unwrap_or(self.started)
                .max(self.started)
        } else {
            self.started
        };
        let start = self.unix_millis(fetch_start);
        entry.fetch_start_monotonic_millis = Some(start);
        if redirected
            && native
                .and_then(|timing| timing.fetch_started_at())
                .is_some()
        {
            entry.redirect_start_monotonic_millis = Some(self.start_monotonic_millis);
            entry.redirect_end_monotonic_millis = Some(start);
        }
        if cache_state == ResponseCacheState::Local {
            entry.connection_timing = Some(ResourceConnectionTiming::at(start, secure));
            return;
        }
        let Some(connection) = native
            .and_then(|timing| timing.connection_timing())
            .and_then(|timing| timing.connection)
        else {
            // A response without a client connection (for example respondWith)
            // uses fetchStart for DNS and connect timing. It performed no TLS
            // handshake, regardless of the requested URL's scheme.
            entry.connection_timing = Some(ResourceConnectionTiming::at(start, false));
            return;
        };
        // Reuse is decided by the selected connection's actual creation time,
        // not by whether this individual transfer opened a socket. Concurrent
        // HTTP/2 streams can legitimately observe setup after their fetch began.
        entry.connection_timing = Some(if connection.connect_started_at < fetch_start {
            ResourceConnectionTiming::at(start, secure)
        } else {
            let (domain_lookup_start, domain_lookup_end) = connection
                .domain_lookup
                .map(|dns| {
                    (
                        self.unix_millis(dns.started_at),
                        self.unix_millis(dns.completed_at),
                    )
                })
                .unwrap_or((start, start));
            ResourceConnectionTiming {
                domain_lookup_start,
                domain_lookup_end,
                connect_start: self.unix_millis(connection.connect_started_at),
                connect_end: self.unix_millis(connection.connect_completed_at),
                secure_connection_start: connection
                    .secure_started_at
                    .filter(|_| secure)
                    .map(|time| self.unix_millis(time)),
            }
        });
    }

    pub(crate) fn apply_child_document_timing(
        &self,
        entry: &mut ResourcePerformanceEntry,
        network: &crate::protocol_types::ChildFrameDocumentNetworkSnapshot,
        expose_document_response: bool,
    ) {
        let timing_allowed = expose_document_response && network.resource_timing_allowed;
        // Cross-origin timing failures use the enclosing frame's actual load
        // boundary, rather than leaking when its response body finished.
        entry.end_monotonic_millis = Some(if timing_allowed {
            self.end()
        } else {
            self.now()
        });
        if let Some(sizes) = self
            .response_timing
            .borrow()
            .as_ref()
            .and_then(|timing| timing.body_sizes)
        {
            entry.encoded_body_size = sizes.encoded as f64;
            entry.decoded_body_size = sizes.decoded as f64;
        }
        entry.apply_response_body_visibility(
            expose_document_response && network.resource_timing_body_visible,
        );
        entry.transfer_size = match network.cache_state {
            ResponseCacheState::None => entry.encoded_body_size + 300.0,
            ResponseCacheState::Local => 0.0,
            ResponseCacheState::Validated => 300.0,
        };
        if !timing_allowed {
            entry.transfer_size = 0.0;
            entry.delivery_type.clear();
            return;
        }
        self.apply_connection_timing(
            entry,
            network.final_url.starts_with("https:"),
            network.resource_timing_redirected,
            network.cache_state,
        );
        if let Some(timing) = self.response_timing.borrow().as_ref() {
            entry.request_start_monotonic_millis = timing.request_start.or_else(|| {
                (network.cache_state == ResponseCacheState::Local).then_some(
                    entry
                        .fetch_start_monotonic_millis
                        .unwrap_or(self.start_monotonic_millis),
                )
            });
            entry.final_response_headers_start_monotonic_millis = timing.final_headers_start;
            entry.first_interim_response_start_monotonic_millis = timing.first_interim_start;
            entry.response_start_monotonic_millis =
                timing.first_interim_start.or(timing.final_headers_start);
        }
        entry.next_hop_protocol = network
            .resource_timing_protocol
            .map(|version| version.protocol_name().to_owned())
            .unwrap_or_default();
    }

    pub(crate) fn failed(&self, url: &Url) -> ResourcePerformanceEntry {
        let mut entry = ResourcePerformanceEntry::from_network_failure(
            url.as_str(),
            self.initiator_type,
            Some(self.start_monotonic_millis),
        );
        entry.end_monotonic_millis = Some(self.end());
        entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_fetch::FetchResponseType::{Basic, Opaque, OpaqueRedirect};

    #[test]
    fn completed_uses_the_response_snapshot_and_keeps_delivery_separate() {
        let timing = FetchResourceTiming {
            initiator_type: "fetch",
            started: std::time::Instant::now(),
            response_timing: Default::default(),
            start_monotonic_millis: 42.0,
            initiator_url: "https://page.test/script.js".to_owned(),
        };
        let url = Url::parse("https://cross.test/body").unwrap();
        let head = ResponseHead {
            request_include_credentials: false,
            final_url: url.clone(),
            status: 200,
            status_text: None,
            headers: vec![
                ("Content-Type".into(), b"text/plain".to_vec()),
                ("Timing-Allow-Origin".into(), b"*".to_vec()),
            ],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            preload_state: Default::default(),
            network_metadata: Default::default(),
        };
        let delivered = AsyncSubresourceFetchResponseFilter::service_worker(Default::default());
        // Fetch response handover uses the filtered response's body info.
        // Opaque responses have empty body info; TAO controls timing separately.
        // https://fetch.spec.whatwg.org/#fetch-finale
        for (kind, tao, service_worker, transfer, size, status) in [
            (Basic, true, false, 309.0, 9.0, 200.0),
            (Opaque, true, false, 300.0, 0.0, 0.0),
            (Basic, false, false, 0.0, 9.0, 200.0),
            (Opaque, false, false, 0.0, 0.0, 0.0),
            (Basic, true, true, 0.0, 9.0, 200.0),
            (Opaque, true, true, 0.0, 0.0, 0.0),
            (Basic, false, true, 0.0, 9.0, 200.0),
            (Opaque, false, true, 0.0, 0.0, 0.0),
            (OpaqueRedirect, true, false, 300.0, 0.0, 0.0),
            (OpaqueRedirect, false, false, 0.0, 0.0, 0.0),
            (OpaqueRedirect, true, true, 0.0, 0.0, 0.0),
            (OpaqueRedirect, false, true, 0.0, 0.0, 0.0),
        ] {
            let metadata = FetchResponseMetadata {
                response_type: kind,
                timing_allow_passed: tao,
                ..Default::default()
            };
            let entry = timing.completed(
                &url,
                &head,
                9,
                &metadata,
                service_worker.then_some(&delivered),
            );
            assert_eq!(entry.transfer_size, transfer);
            assert_eq!(entry.encoded_body_size, size);
            assert_eq!(entry.decoded_body_size, size);
            assert_eq!(entry.response_status, status);
        }
    }
}
