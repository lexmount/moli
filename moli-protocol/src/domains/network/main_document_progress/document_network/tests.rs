use super::*;
use moli_fetch::{NetworkRequestExtraInfo, NetworkRequestObservation, NetworkResponseObservation};
use serde_json::Value;

use super::super::gate::MainDocumentProgressOutputTarget;

fn target() -> MainDocumentProgressEventTarget {
    MainDocumentProgressEventTarget {
        session_ids: vec![Some("SID-document".into())],
        request_id: "REQ-document".into(),
        loader_id: "LOADER-document".into(),
        frame_id: "FRAME-document".into(),
        timestamp: 1.0,
    }
}

fn url(hop: usize) -> Url {
    Url::parse(&format!("https://example.test/{hop}")).unwrap()
}

fn exchanges() -> Vec<NetworkResponseExtraInfo> {
    (0..3)
        .map(|hop| NetworkResponseExtraInfo {
            request_extra_info: NetworkRequestExtraInfo {
                headers: vec![("User-Agent".into(), format!("transport-agent-{hop}"))],
                cookie_report: Default::default(),
            },
            status: if hop < 2 { 302 } else { 304 },
            headers: vec![("X-Wire-Hop".into(), hop.to_string().into_bytes())],
            cookie_set_reports: Vec::new(),
        })
        .collect()
}

fn redirects(exchanges: &[NetworkResponseExtraInfo]) -> Vec<RedirectInfo> {
    (0..2)
        .map(|hop| RedirectInfo {
            source: moli_fetch::RedirectSource::Network,
            from_url: url(hop),
            to_url: url(hop + 1),
            status: 302,
            headers: vec![("X-Visible-Hop".into(), hop.to_string().into_bytes())],
            network_extra_info_available: true,
            request_extra_info: None,
            dispatched_request: Some(std::sync::Arc::new(moli_fetch::DispatchedRequest {
                load_metadata: None,
                method: if hop == 0 { "POST" } else { "GET" }.into(),
                headers: vec![("X-Dispatch-Hop".into(), hop.to_string())],
                body: (hop == 0).then(|| bytes::Bytes::from_static(b"redirect upload")),
                body_text: (hop == 0).then(|| std::sync::Arc::from("redirect upload")),
            })),
            response_extra_info: Some(exchanges[hop].clone()),
            redirect_has_extra_info: true,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            network_metadata: moli_fetch::NegotiatedHttpVersion::Http11.into(),
        })
        .collect()
}

fn journal(exchanges: &[NetworkResponseExtraInfo]) -> NetworkObservationJournal {
    NetworkObservationJournal::from_exchanges(
        exchanges
            .iter()
            .enumerate()
            .map(|(hop, info)| {
                NetworkExchangeObservation::new(
                    NetworkRequestObservation::new(info.request_extra_info.headers.clone()),
                    Some(NetworkResponseObservation::new(
                        info.status,
                        info.headers.clone(),
                    )),
                )
                .with_redirect_hop(hop)
            })
            .collect(),
    )
}

fn messages(events: Vec<MainDocumentNavigationProgressEvent>) -> Vec<Value> {
    let mut output = Vec::new();
    let mut sink = MainDocumentProgressOutputTarget::background_events(&mut output);
    for event in events {
        event.emit_into(&mut sink);
    }
    output
        .into_iter()
        .filter_map(|event| event.into_wire_message())
        .collect()
}

#[test]
fn document_observations_preserve_each_hop_after_fetch_announcement() {
    let exchanges = exchanges();
    let redirects = redirects(&exchanges);
    let journal = journal(&exchanges);
    let headers = vec![("X-Visible-Response".into(), b"merged".to_vec())];
    for announced in 0..=2 {
        let mut results = Vec::new();
        for observations in [
            DocumentNetworkObservations::Journal(&journal),
            DocumentNetworkObservations::Snapshot {
                redirects: &redirects,
                final_response: exchanges.last(),
            },
        ] {
            let mut events = document_hop_progress_events(
                target(),
                announced,
                &[("X-Declared".into(), "initial".into())],
                None,
                None,
                &redirects,
                observations,
                true,
            );
            events.push(observations.response_event(
                target(),
                2,
                DocumentNetworkResponse {
                    final_url: &url(2),
                    mime_type: None,
                    status: 200,
                    headers: &headers,
                    cookie_set_reports: &[],
                    from_cache: false,
                    network_metadata: moli_fetch::NegotiatedHttpVersion::Http2.into(),
                    encoded_data_length: 31,
                },
                true,
                true,
                true,
            ));
            let output = messages(events);
            let requests: Vec<_> = output
                .iter()
                .filter(|event| event["method"] == "Network.requestWillBeSent")
                .collect();
            assert_eq!(requests.len(), 2 - announced);
            for (hop, request) in (announced..2).zip(requests) {
                assert_eq!(request["params"]["request"]["url"], url(hop + 1).as_str());
                assert_eq!(
                    request["params"]["redirectResponse"]["headers"]["X-Visible-Hop"],
                    hop.to_string()
                );
                assert_eq!(request["params"]["redirectHasExtraInfo"], true);
                assert_eq!(
                    request["params"]["request"]["method"],
                    if hop == 0 { "POST" } else { "GET" }
                );
                if hop == 0 {
                    assert_eq!(request["params"]["request"]["postData"], "redirect upload");
                }
            }
            let requests: Vec<_> = output
                .iter()
                .filter(|event| event["method"] == "Network.requestWillBeSentExtraInfo")
                .collect();
            assert_eq!(requests.len(), 3 - announced);
            for (hop, request) in (announced..3).zip(requests) {
                assert_eq!(
                    request["params"]["headers"]["User-Agent"],
                    format!("transport-agent-{hop}")
                );
            }
            let responses: Vec<_> = output
                .iter()
                .filter(|event| event["method"] == "Network.responseReceivedExtraInfo")
                .collect();
            assert_eq!(responses.len(), 3 - announced);
            for (hop, response) in (announced..3).zip(responses) {
                assert_eq!(response["params"]["headers"]["X-Wire-Hop"], hop.to_string());
                assert_eq!(
                    response["params"]["statusCode"],
                    if hop < 2 { 302 } else { 304 }
                );
            }
            let response = output.last().unwrap();
            assert_eq!(response["method"], "Network.responseReceived");
            assert_eq!(response["params"]["response"]["status"], 200);
            assert_eq!(
                response["params"]["response"]["headers"]["X-Visible-Response"],
                "merged"
            );
            assert_eq!(response["params"]["response"]["protocol"], "h2");
            assert_eq!(response["params"]["hasExtraInfo"], true);
            results.push(output);
        }
        // Live and completed sources retain their allowed cross-event timing;
        // each event kind carries identical ordered hop metadata in both paths.
        for method in [
            "Network.requestWillBeSent",
            "Network.requestWillBeSentExtraInfo",
            "Network.responseReceivedExtraInfo",
            "Network.responseReceived",
        ] {
            let matching = |output: &Vec<Value>| {
                output
                    .iter()
                    .filter(|event| event["method"] == method)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                matching(&results[0]),
                matching(&results[1]),
                "{method}, announced={announced}"
            );
        }
    }
}

#[test]
fn document_snapshot_requires_a_complete_observed_pair() {
    let exchanges = exchanges();
    let mut redirects = redirects(&exchanges);
    for redirect in &mut redirects {
        redirect.response_extra_info = None;
    }
    let observations = DocumentNetworkObservations::Snapshot {
        redirects: &redirects,
        final_response: None,
    };
    let events =
        document_hop_progress_events(target(), 0, &[], None, None, &redirects, observations, true);
    let output = messages(events);
    assert_eq!(output.len(), 2);
    for event in output {
        assert_eq!(event["method"], "Network.requestWillBeSent");
        assert_eq!(event["params"]["redirectHasExtraInfo"], false);
    }
    let journal =
        NetworkObservationJournal::from_request_observation(NetworkRequestObservation::new(vec![
            ("User-Agent".into(), "failed-transport".into()),
        ]));
    let output = messages(document_hop_progress_events(
        target(),
        0,
        &[],
        None,
        None,
        &[],
        DocumentNetworkObservations::Journal(&journal),
        false,
    ));
    assert_eq!(output.len(), 1);
    assert_eq!(output[0]["method"], "Network.requestWillBeSentExtraInfo");
    assert_eq!(
        output[0]["params"]["headers"]["User-Agent"],
        "failed-transport"
    );
}

#[test]
fn document_snapshot_uses_transport_cookie_reports_after_response_rewrite() {
    let mut exchanges = exchanges();
    for info in &mut exchanges {
        info.cookie_set_reports = vec![moli_cookie_jar::StoredCookieSetReport {
            status: moli_cookie_jar::StoredCookieSetStatus::Rejected(
                moli_cookie_jar::StoredCookieSetRejectionReason::Parse,
            ),
            rejection_reasons: vec![moli_cookie_jar::StoredCookieSetRejectionReason::Parse],
            warning_reasons: Vec::new(),
            effective_same_site: None,
        }];
    }
    let redirects = redirects(&exchanges);
    let observations = DocumentNetworkObservations::Snapshot {
        redirects: &redirects,
        final_response: exchanges.last(),
    };
    let events =
        document_hop_progress_events(target(), 0, &[], None, None, &redirects, observations, true);
    let reports: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            MainDocumentNavigationProgressEvent::ResponseReceivedExtraInfo {
                cookie_set_reports,
                ..
            } => Some(cookie_set_reports),
            _ => None,
        })
        .collect();
    assert_eq!(
        reports,
        vec![
            exchanges[0].cookie_set_reports.clone(),
            exchanges[1].cookie_set_reports.clone()
        ]
    );
    let response = observations.response_event(
        target(),
        2,
        DocumentNetworkResponse {
            final_url: &url(2),
            mime_type: None,
            status: 200,
            headers: &[],
            cookie_set_reports: &[],
            from_cache: false,
            network_metadata: Default::default(),
            encoded_data_length: 0,
        },
        true,
        true,
        true,
    );
    let MainDocumentNavigationProgressEvent::ResponseReceived {
        cookie_set_reports, ..
    } = response
    else {
        panic!("expected final response");
    };
    assert_eq!(cookie_set_reports, exchanges[2].cookie_set_reports);
}
