//! Shared projection of transport observations for top-level and iframe Documents.
//!
//! Lifecycle owners retain their publication gates. This module only borrows
//! their existing journal or completed snapshot to build Document network events.

use moli_cookie_jar::{StoredCookieQueryReport, StoredCookieSetReport};
use moli_core::page::SubresourceRequestInitiatorType;
use moli_fetch::{
    NegotiatedHttpVersion, NetworkExchangeObservation, NetworkObservationJournal,
    NetworkResponseExtraInfo, RedirectInfo,
};
use url::Url;

use super::{
    MainDocumentNavigationProgressEvent, MainDocumentProgressEventTarget,
    MainDocumentRedirectResponse, request_extra_info_event,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) enum DocumentNetworkObservations<'a> {
    Journal(&'a NetworkObservationJournal),
    Snapshot {
        redirects: &'a [RedirectInfo],
        final_response: Option<&'a NetworkResponseExtraInfo>,
    },
    Unobserved,
}

pub(super) struct DocumentNetworkResponse<'a> {
    pub(super) final_url: &'a Url,
    pub(super) status: u16,
    pub(super) headers: &'a [(String, Vec<u8>)],
    pub(super) cookie_set_reports: &'a [StoredCookieSetReport],
    pub(super) from_cache: bool,
    pub(super) negotiated_http_version: Option<NegotiatedHttpVersion>,
    pub(super) encoded_data_length: usize,
}

impl<'a> DocumentNetworkObservations<'a> {
    fn snapshot_response(self, hop: usize) -> Option<&'a NetworkResponseExtraInfo> {
        match self {
            Self::Snapshot {
                redirects,
                final_response,
            } if hop == redirects.len() => final_response,
            Self::Snapshot { redirects, .. } => redirects.get(hop)?.response_extra_info.as_ref(),
            Self::Journal(_) | Self::Unobserved => None,
        }
    }

    fn request_available(
        self,
        hop: usize,
        redirects: &[RedirectInfo],
        final_available: bool,
    ) -> bool {
        match self {
            Self::Journal(journal) => {
                journal.exchanges_for_redirect_hop(hop).next().is_some()
                    || redirects
                        .get(hop)
                        .is_some_and(|redirect| redirect.network_extra_info_available)
                    || (hop == redirects.len() && final_available)
            }
            Self::Snapshot { .. } => self.snapshot_response(hop).is_some(),
            Self::Unobserved => false,
        }
    }

    fn response_available(self, hop: usize) -> bool {
        match self {
            Self::Journal(journal) => journal.has_response_observation_for_redirect_hop(hop),
            Self::Snapshot { .. } => self.snapshot_response(hop).is_some(),
            Self::Unobserved => false,
        }
    }

    fn redirect_has_extra_info(self, redirect: &RedirectInfo) -> bool {
        match self {
            Self::Journal(_) => redirect.network_extra_info_available,
            Self::Snapshot { .. } => {
                redirect.redirect_has_extra_info && redirect.response_extra_info.is_some()
            }
            Self::Unobserved => false,
        }
    }

    fn response_before_redirect(self, redirect: &RedirectInfo) -> bool {
        // Completed snapshots already hold a paired exchange. Live journal
        // delivery preserves the existing ordering of network/internal redirects.
        matches!(self, Self::Snapshot { .. }) || !redirect.network_extra_info_available
    }

    fn request_event(
        self,
        target: MainDocumentProgressEventTarget,
        hop: usize,
        fallback_headers: &[(String, String)],
        fallback_cookies: Option<StoredCookieQueryReport>,
    ) -> MainDocumentNavigationProgressEvent {
        let (headers, cookie_report) = match self {
            Self::Journal(journal) => {
                // Authentication exchanges share a logical hop. The live
                // request event retains its first request observation.
                let request = journal
                    .exchanges_for_redirect_hop(hop)
                    .next()
                    .map(NetworkExchangeObservation::request)
                    .filter(|request| !request.truncated());
                (
                    request.map_or(fallback_headers, |request| request.headers()),
                    fallback_cookies,
                )
            }
            Self::Snapshot { .. } => self.snapshot_response(hop).map_or(
                (fallback_headers, fallback_cookies),
                |response| {
                    (
                        &response.request_extra_info.headers,
                        Some(response.request_extra_info.cookie_report.clone()),
                    )
                },
            ),
            Self::Unobserved => (fallback_headers, fallback_cookies),
        };
        request_extra_info_event(target, headers.to_vec(), cookie_report)
    }

    fn response_metadata<'b>(
        &'b self,
        hop: usize,
        fallback_status: u16,
        fallback_headers: &'b [(String, Vec<u8>)],
    ) -> (u16, &'b [(String, Vec<u8>)]) {
        match self {
            Self::Journal(journal) => journal
                .response_observation_for_redirect_hop(hop)
                .filter(|response| !response.truncated())
                .map_or((fallback_status, fallback_headers), |response| {
                    (response.status(), response.headers())
                }),
            Self::Snapshot { .. } => self
                .snapshot_response(hop)
                .map_or((fallback_status, fallback_headers), |response| {
                    (response.status, response.headers.as_slice())
                }),
            Self::Unobserved => (fallback_status, fallback_headers),
        }
    }

    fn response_cookie_reports<'b>(
        &'b self,
        hop: usize,
        fallback: &'b [StoredCookieSetReport],
    ) -> &'b [StoredCookieSetReport] {
        self.snapshot_response(hop)
            .map_or(fallback, |info| info.cookie_set_reports.as_slice())
    }

    pub(super) fn response_event(
        self,
        target: MainDocumentProgressEventTarget,
        hop: usize,
        response: DocumentNetworkResponse<'_>,
        network_extra_info_available: bool,
        emit_extra_info: bool,
        has_extra_info: bool,
    ) -> MainDocumentNavigationProgressEvent {
        let (extra_info_status, extra_info_headers) =
            self.response_metadata(hop, response.status, response.headers);
        let cookie_set_reports = self.response_cookie_reports(hop, response.cookie_set_reports);
        let observation = match self {
            Self::Journal(journal) => journal.response_observation_for_redirect_hop(hop),
            Self::Snapshot { .. } | Self::Unobserved => None,
        };
        MainDocumentNavigationProgressEvent::ResponseReceived {
            peer: observation.and_then(|response| response.peer()),
            tls: observation.and_then(|response| response.tls()).cloned(),
            target,
            final_url: response.final_url.clone(),
            status: response.status,
            headers: response.headers.to_vec(),
            cookie_set_reports: cookie_set_reports.to_vec(),
            extra_info_status,
            extra_info_headers: extra_info_headers.to_vec(),
            network_extra_info_available,
            emit_extra_info,
            encoded_data_length: response.encoded_data_length,
            from_cache: response.from_cache,
            negotiated_http_version: response.negotiated_http_version,
            has_extra_info,
        }
    }
}

pub(super) fn observed_response_metadata(
    journal: &NetworkObservationJournal,
    hop: usize,
    fallback_status: u16,
    fallback_headers: &[(String, Vec<u8>)],
) -> (u16, Vec<(String, Vec<u8>)>) {
    let source = DocumentNetworkObservations::Journal(journal);
    let (status, headers) = source.response_metadata(hop, fallback_status, fallback_headers);
    (status, headers.to_vec())
}

/// Project the unpublished hops from a response admitted by the loader.
#[allow(clippy::too_many_arguments)]
pub(super) fn document_hop_progress_events(
    target: MainDocumentProgressEventTarget,
    announced_redirects: usize,
    initial_request_headers: &[(String, String)],
    initial_request_cookie_report: Option<&StoredCookieQueryReport>,
    final_request_cookie_report: Option<&StoredCookieQueryReport>,
    redirect_chain: &[RedirectInfo],
    observations: DocumentNetworkObservations<'_>,
    final_network_extra_info_available: bool,
) -> Vec<MainDocumentNavigationProgressEvent> {
    let mut events = Vec::new();
    let initial_network_extra_info_available =
        observations.request_available(0, redirect_chain, final_network_extra_info_available);
    if announced_redirects == 0 && initial_network_extra_info_available {
        let initial_request_cookie_report = if redirect_chain.is_empty() {
            final_request_cookie_report
                .cloned()
                .or_else(|| initial_request_cookie_report.cloned())
        } else {
            initial_request_cookie_report.cloned()
        };
        events.push(observations.request_event(
            target.clone(),
            0,
            initial_request_headers,
            initial_request_cookie_report,
        ));
    }
    // The last announced redirect may lead to a request whose network
    // observation only arrived in this batch.
    for (index, redirect) in redirect_chain
        .iter()
        .enumerate()
        .skip(announced_redirects.saturating_sub(1))
    {
        let target = target.clone();
        let announce_redirect = index >= announced_redirects;
        let observed_response_available =
            announce_redirect && observations.response_available(index);
        let response_before_redirect = observations.response_before_redirect(redirect);
        let redirect_has_extra_info = observations.redirect_has_extra_info(redirect);
        if observed_response_available && response_before_redirect {
            let (status, headers) =
                observations.response_metadata(index, redirect.status, &redirect.headers);
            events.push(
                MainDocumentNavigationProgressEvent::ResponseReceivedExtraInfo {
                    target: target.clone(),
                    headers: headers.to_vec(),
                    status,
                    cookie_set_reports: observations
                        .response_cookie_reports(index, &redirect.cookie_set_reports)
                        .to_vec(),
                },
            );
        }
        if announce_redirect && let Some(request) = redirect.dispatched_request.as_deref() {
            events.push(MainDocumentNavigationProgressEvent::RequestWillBeSent {
                target: target.clone(),
                url: redirect.to_url.clone(),
                method: request.method.clone(),
                request_body: request.body_text().map(|text| text.into_owned()),
                request_headers: request.headers.clone(),
                load_metadata: request.load_metadata,
                request_initiator_type: SubresourceRequestInitiatorType::Other,
                redirect_response: Box::new(Some(MainDocumentRedirectResponse {
                    url: redirect.from_url.clone(),
                    status: redirect.status,
                    status_text: critical_client_hint_internal_redirect_status_text(
                        &redirect.from_url,
                        &redirect.to_url,
                        redirect.status,
                        redirect_has_extra_info,
                        observed_response_available,
                    ),
                    headers: redirect.headers.clone(),
                    from_cache: redirect.from_cache,
                    negotiated_http_version: redirect.negotiated_http_version,
                })),
                redirect_has_extra_info,
                cookie_access_report: redirect.request_cookie_report.clone(),
            });
        }
        if observed_response_available && !response_before_redirect {
            let (status, headers) =
                observations.response_metadata(index, redirect.status, &redirect.headers);
            events.push(
                MainDocumentNavigationProgressEvent::ResponseReceivedExtraInfo {
                    target: target.clone(),
                    headers: headers.to_vec(),
                    status,
                    cookie_set_reports: observations
                        .response_cookie_reports(index, &redirect.cookie_set_reports)
                        .to_vec(),
                },
            );
        }
        let request_network_extra_info_available = observations.request_available(
            index + 1,
            redirect_chain,
            final_network_extra_info_available,
        );
        if request_network_extra_info_available {
            let cookie_report = redirect.request_cookie_report.clone().or_else(|| {
                (index + 1 == redirect_chain.len())
                    .then(|| final_request_cookie_report.cloned())
                    .flatten()
            });
            events.push(
                observations.request_event(
                    target,
                    index + 1,
                    redirect
                        .dispatched_request
                        .as_ref()
                        .map_or(&[], |request| request.headers.as_slice()),
                    cookie_report,
                ),
            );
        }
    }
    events
}

fn critical_client_hint_internal_redirect_status_text(
    from_url: &Url,
    to_url: &Url,
    status: u16,
    redirect_has_extra_info: bool,
    discarded_network_response_has_extra_info: bool,
) -> Option<String> {
    (status == 307
        && from_url == to_url
        && !redirect_has_extra_info
        && discarded_network_response_has_extra_info)
        .then(|| "Internal Redirect".to_owned())
}
