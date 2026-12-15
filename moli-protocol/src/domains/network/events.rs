use crate::automation::{
    AutomationEvent, DevToolsFetchRequestId, DevToolsFrameId, DevToolsLoaderId,
    DevToolsNetworkInterceptId, DevToolsNetworkResourceType, DevToolsRequestId, DevToolsTargetId,
    NetworkRedirectResponseEvent, NetworkRequestBody, NetworkRequestEvent,
};
use moli_cookie_jar::StoredCookieSetReport;
use moli_core::page::{
    NavigationRedirect, SubresourceRequestInitiatorType, WebSocketFrameDirection,
    WebSocketFrameOpcode,
};
use moli_fetch::{RequestLoadMetadata, RequestResourceType, ResourceLoadPriority};
use moli_protocol_cdp_defs::LocalCdpEvent;
use moli_web_mime::{mime_charset, response_header_value};
use serde_json::map::Entry;
use serde_json::{Value, json};
use url::Url;

use super::*;
use crate::conn::BackgroundProtocolEvent;

pub(crate) use moli_fetch::NET_ERR_ABORTED_ERROR_TEXT;

pub(crate) fn loading_failed_canceled(error_text: &str) -> bool {
    error_text == NET_ERR_ABORTED_ERROR_TEXT
}

pub(crate) trait CdpNetworkAutomationEventSink {
    fn push_protocol_event(&mut self, event: BackgroundProtocolEvent);

    fn push_request_will_be_sent_extra_info(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        headers: serde_json::Map<String, Value>,
        cookie_access_report: Value,
        associated_cookies: Vec<Value>,
        request_time: f64,
    );

    fn push_response_received_extra_info(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        headers: serde_json::Map<String, Value>,
        status_code: u16,
        cookie_reports: Vec<Value>,
        blocked_cookies: Vec<Value>,
    );

    fn push_websocket_created(&mut self, session_id: Option<&str>, request_id: &str, url: &Url);

    fn push_websocket_will_send_handshake_request(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        timestamp: f64,
        headers: serde_json::Map<String, Value>,
    );

    fn push_websocket_handshake_response_received(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        timestamp: f64,
        status: u16,
        status_text: &str,
        headers: serde_json::Map<String, Value>,
    );

    fn push_websocket_frame(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        timestamp: f64,
        direction: WebSocketFrameDirection,
        opcode: WebSocketFrameOpcode,
        payload_length: usize,
    );

    fn push_network_automation_event(
        &mut self,
        method: LocalCdpEvent,
        params: Value,
        session_id: Option<&str>,
        event: AutomationEvent,
    );
}

impl CdpNetworkAutomationEventSink for Vec<BackgroundProtocolEvent> {
    fn push_protocol_event(&mut self, event: BackgroundProtocolEvent) {
        self.push(event);
    }

    fn push_request_will_be_sent_extra_info(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        headers: serde_json::Map<String, Value>,
        cookie_access_report: Value,
        associated_cookies: Vec<Value>,
        request_time: f64,
    ) {
        self.push(
            BackgroundProtocolEvent::network_request_will_be_sent_extra_info(
                session_id,
                request_id,
                headers,
                cookie_access_report,
                associated_cookies,
                request_time,
            ),
        );
    }

    fn push_response_received_extra_info(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        headers: serde_json::Map<String, Value>,
        status_code: u16,
        cookie_reports: Vec<Value>,
        blocked_cookies: Vec<Value>,
    ) {
        self.push(
            BackgroundProtocolEvent::network_response_received_extra_info(
                session_id,
                request_id,
                headers,
                status_code,
                cookie_reports,
                blocked_cookies,
            ),
        );
    }

    fn push_websocket_created(&mut self, session_id: Option<&str>, request_id: &str, url: &Url) {
        self.push(BackgroundProtocolEvent::network_websocket_created(
            session_id,
            request_id,
            url.as_str(),
        ));
    }

    fn push_websocket_will_send_handshake_request(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        timestamp: f64,
        headers: serde_json::Map<String, Value>,
    ) {
        self.push(
            BackgroundProtocolEvent::network_websocket_will_send_handshake_request(
                session_id, request_id, timestamp, headers,
            ),
        );
    }

    fn push_websocket_handshake_response_received(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        timestamp: f64,
        status: u16,
        status_text: &str,
        headers: serde_json::Map<String, Value>,
    ) {
        self.push(
            BackgroundProtocolEvent::network_websocket_handshake_response_received(
                session_id,
                request_id,
                timestamp,
                status,
                status_text,
                headers,
            ),
        );
    }

    fn push_websocket_frame(
        &mut self,
        session_id: Option<&str>,
        request_id: &str,
        timestamp: f64,
        direction: WebSocketFrameDirection,
        opcode: WebSocketFrameOpcode,
        payload_length: usize,
    ) {
        self.push(BackgroundProtocolEvent::network_websocket_frame(
            session_id,
            request_id,
            timestamp,
            direction,
            opcode,
            payload_length,
        ));
    }

    fn push_network_automation_event(
        &mut self,
        method: LocalCdpEvent,
        mut params: Value,
        session_id: Option<&str>,
        event: AutomationEvent,
    ) {
        apply_blocked_intercepts_marker(&mut params, &event);
        self.push(BackgroundProtocolEvent::immediate_automation_event(
            method, params, session_id, event,
        ));
    }
}

fn apply_blocked_intercepts_marker(params: &mut Value, event: &AutomationEvent) {
    let blocked_intercepts: &[DevToolsNetworkInterceptId] = match event {
        AutomationEvent::NetworkBeforeRequestSent(network_event)
        | AutomationEvent::NetworkResponseStarted(network_event)
        | AutomationEvent::NetworkAuthRequired(network_event)
        | AutomationEvent::RequestPaused(network_event)
        | AutomationEvent::NetworkResponseCompleted(network_event)
        | AutomationEvent::NetworkFetchError(network_event) => {
            network_event.blocked_intercepts.as_slice()
        }
        _ => &[],
    };
    if !blocked_intercepts.is_empty() {
        params["__moliBlockedInterceptors"] = Value::Array(
            blocked_intercepts
                .iter()
                .map(|intercept| Value::from(intercept.as_str()))
                .collect(),
        );
    }
}

fn bidi_request_initiator_type_override(
    initiator_type: SubresourceRequestInitiatorType,
) -> Option<&'static str> {
    match initiator_type.as_bidi_request_initiator_type() {
        Some("css") => Some("css"),
        _ => None,
    }
}

pub(crate) fn emit_request_will_be_sent_extra_info(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    request_headers: &[(String, String)],
    cookie_access_report: &moli_cookie_jar::StoredCookieQueryReport,
    request_time: f64,
) {
    out.push_request_will_be_sent_extra_info(
        session_id,
        request_id,
        request_headers_as_json_object(request_headers, Some(cookie_access_report)),
        cookie_query_report_to_json(cookie_access_report),
        associated_cookies_to_json(cookie_access_report),
        request_time,
    );
}

pub(crate) fn emit_request_will_be_sent(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    max_post_data_size: Option<usize>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    document_url: &Url,
    request_url: &Url,
    method: &str,
    request_body: Option<NetworkRequestBody>,
    request_headers: &[(String, String)],
    resource_type: DevToolsNetworkResourceType,
    load_metadata: Option<RequestLoadMetadata>,
    request_initiator_type: SubresourceRequestInitiatorType,
    redirect_response: Option<(
        &Url,
        u16,
        &[(String, Vec<u8>)],
        bool,
        &moli_fetch::NetworkResponseMetadata,
    )>,
    redirect_has_extra_info: bool,
    cookie_access_report: Option<&moli_cookie_jar::StoredCookieQueryReport>,
    emit_request_extra_info: bool,
    blocked_intercepts: &[DevToolsNetworkInterceptId],
) {
    if redirect_response.is_some_and(|(_, _, _, from_cache, _)| from_cache) {
        emit_request_served_from_cache(out, session_id, request_id);
    }
    emit_network_before_request_sent(
        out,
        NetworkRequestEvent {
            load_metadata,
            target_id: DevToolsTargetId::from(frame_id),
            frame_id: (!frame_id.is_empty()).then(|| DevToolsFrameId::from(frame_id)),
            request_id: DevToolsRequestId::from(request_id),
            loader_id: Some(DevToolsLoaderId::from(loader_id)),
            url: request_url.as_str().to_owned(),
            document_url: Some(document_url.as_str().to_owned()),
            method: Some(method.to_owned()),
            request_headers: request_headers.to_vec(),
            request_body,
            request_initiator_type: Some(request_initiator_type.as_cdp_initiator_type().to_owned()),
            bidi_request_initiator_type: bidi_request_initiator_type_override(
                request_initiator_type,
            )
            .map(str::to_owned),
            redirect_response: redirect_response.map(
                |(
                    redirect_url,
                    redirect_status,
                    redirect_headers,
                    redirect_from_cache,
                    network_metadata,
                )| {
                    NetworkRedirectResponseEvent {
                        url: redirect_url.as_str().to_owned(),
                        status: redirect_status,
                        status_text: None,
                        response_headers: redirect_headers.to_vec(),
                        encoded_data_length: 0,
                        from_cache: redirect_from_cache,
                        response_connection: network_metadata.connection.clone(),
                        response_protocol: network_metadata
                            .negotiated_http_version
                            .map(|version| version.protocol_name().to_owned()),
                    }
                },
            ),
            redirect_has_extra_info,
            request_cookie_report: cookie_access_report.cloned(),
            resource_type: Some(resource_type),
            timestamp: Some(timestamp),
            wall_time: Some(timestamp),
            status: None,
            status_text: None,
            response_headers: Vec::new(),
            response_mime_type: None,
            response_connection: None,
            response_protocol: None,
            encoded_data_length: None,
            from_cache: false,
            has_extra_info: false,
            error_text: None,
            loading_failed_canceled: false,
            blocked_intercepts: blocked_intercepts.to_vec(),
            fetch_request_id: None,
            network_id: None,

            auth_challenge: None,
        },
        session_id,
        max_post_data_size,
        emit_request_extra_info,
    );
    if emit_request_extra_info && let Some(cookie_access_report) = cookie_access_report {
        emit_request_will_be_sent_extra_info(
            out,
            session_id,
            request_id,
            request_headers,
            cookie_access_report,
            timestamp,
        );
    }
}

pub(crate) fn fetch_subresource_initial_request_network_events(
    session_id: Option<&str>,
    max_post_data_size: Option<usize>,
    output: &TargetSubresourceFetchPauseNetworkOutput,
) -> Vec<BackgroundProtocolEvent> {
    let resource_type = output.resource_type().into();
    let request = output.request();
    let redirect_with_extra_info = output.redirect().filter(|redirect| {
        redirect.redirect_has_extra_info
            && (output.child_document().is_none() || redirect.response_extra_info.is_some())
    });
    let event = NetworkRequestEvent {
        load_metadata: request.load_metadata,
        target_id: DevToolsTargetId::from(output.frame_id()),
        frame_id: Some(DevToolsFrameId::from(output.frame_id())),
        request_id: DevToolsRequestId::from(output.network_request_id()),
        loader_id: Some(DevToolsLoaderId::from(output.loader_id())),
        url: request.url.as_str().to_owned(),
        document_url: Some(output.document_url().as_str().to_owned()),
        method: Some(request.method.clone()),
        request_headers: request.headers.to_byte_strings(),
        request_body: request.body.clone(),
        request_initiator_type: Some(
            output
                .request_initiator_type()
                .as_cdp_initiator_type()
                .to_owned(),
        ),
        bidi_request_initiator_type: bidi_request_initiator_type_override(
            output.request_initiator_type(),
        )
        .map(str::to_owned),
        redirect_response: output
            .redirect()
            .map(|redirect| NetworkRedirectResponseEvent {
                url: redirect.from_url.as_str().to_owned(),
                status: redirect.status,
                status_text: None,
                response_headers: redirect.headers.clone(),
                encoded_data_length: 0,
                from_cache: redirect.from_cache,
                response_connection: redirect.network_metadata.connection.clone(),
                response_protocol: redirect
                    .network_metadata
                    .negotiated_http_version
                    .map(|version| version.protocol_name().to_owned()),
            }),
        redirect_has_extra_info: redirect_with_extra_info.is_some(),
        request_cookie_report: request.cookie_report.clone(),
        resource_type: Some(resource_type),
        timestamp: Some(output.timestamp()),
        wall_time: Some(output.timestamp()),
        status: None,
        status_text: None,
        response_headers: Vec::new(),
        response_mime_type: None,
        response_connection: None,
        response_protocol: None,
        encoded_data_length: None,
        from_cache: false,
        has_extra_info: false,
        error_text: None,
        loading_failed_canceled: false,
        blocked_intercepts: output.blocked_intercepts().to_vec(),
        fetch_request_id: output.fetch_request_id().map(DevToolsFetchRequestId::from),
        network_id: None,

        auth_challenge: None,
    };
    let mut events = Vec::new();
    if output.child_document().is_some()
        && let Some(info) =
            redirect_with_extra_info.and_then(|redirect| redirect.response_extra_info.as_ref())
    {
        emit_request_will_be_sent_extra_info(
            &mut events,
            session_id,
            output.network_request_id(),
            &info.request_extra_info.headers,
            &info.request_extra_info.cookie_report,
            output.timestamp(),
        );
    }
    // Chromium's pause-side requestWillBeSent omits the transport Cookie
    // header and does not synthesize requestWillBeSentExtraInfo from the cookie
    // lookup. The network stack owns the single ExtraInfo event for this hop.
    emit_network_before_request_sent(&mut events, event, session_id, max_post_data_size, false);
    if let Some(redirect) = redirect_with_extra_info {
        emit_redirect_response_received_extra_info(
            &mut events,
            session_id,
            output.network_request_id(),
            redirect,
        );
    }
    events
}

pub(crate) fn emit_response_received_extra_info(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    response_headers: &[(String, Vec<u8>)],
    status: u16,
    cookie_set_reports: &[StoredCookieSetReport],
) {
    // CDP represents repeated raw response fields under one key, with their
    // values joined by newlines in the order they were received.
    let mut headers = serde_json::Map::with_capacity(response_headers.len());
    for (name, value) in response_headers {
        let value = moli_fetch::decode_header_value(value);
        match headers.entry(name) {
            Entry::Vacant(entry) => {
                entry.insert(Value::String(value.into_owned()));
            }
            Entry::Occupied(mut entry) => {
                let Value::String(values) = entry.get_mut() else {
                    unreachable!("extra info header values are strings");
                };
                values.push('\n');
                values.push_str(&value);
            }
        }
    }
    out.push_response_received_extra_info(
        session_id,
        request_id,
        headers,
        status,
        cookie_set_reports
            .iter()
            .map(cookie_set_report_to_json)
            .collect(),
        Vec::new(),
    );
}

pub(crate) fn emit_redirect_response_received_extra_info(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    redirect: &NavigationRedirect,
) {
    if !redirect.redirect_has_extra_info {
        return;
    }
    let (headers, status, cookie_set_reports) = match &redirect.response_extra_info {
        Some(response) => (
            response.headers.as_slice(),
            response.status,
            response.cookie_set_reports.as_slice(),
        ),
        None => (
            redirect.headers.as_slice(),
            redirect.status,
            redirect.cookie_set_reports.as_slice(),
        ),
    };
    emit_response_received_extra_info(
        out,
        session_id,
        request_id,
        headers,
        status,
        cookie_set_reports,
    );
}

pub(crate) fn emit_response_received(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    final_url: &Url,
    status: u16,
    status_text: Option<&str>,
    response_headers: &[(String, Vec<u8>)],
    cookie_set_reports: &[StoredCookieSetReport],
    encoded_data_length: usize,
    from_cache: bool,
    network_metadata: &moli_fetch::NetworkResponseMetadata,
    network_extra_info_available: bool,
    resource_type: DevToolsNetworkResourceType,
    blocked_intercepts: &[DevToolsNetworkInterceptId],
    fetch_request_id: Option<&str>,
) {
    if from_cache {
        emit_request_served_from_cache(out, session_id, request_id);
    }
    let has_extra_info = network_extra_info_available || !cookie_set_reports.is_empty();
    emit_response_started(
        out,
        session_id,
        request_id,
        frame_id,
        loader_id,
        timestamp,
        final_url,
        status,
        status_text,
        None,
        response_headers,
        encoded_data_length,
        from_cache,
        network_metadata,
        has_extra_info,
        resource_type,
        blocked_intercepts,
        fetch_request_id,
    );
    if has_extra_info {
        emit_response_received_extra_info(
            out,
            session_id,
            request_id,
            response_headers,
            status,
            cookie_set_reports,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_response_received_without_extra_info_event(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    final_url: &Url,
    status: u16,
    status_text: Option<&str>,
    response_headers: &[(String, Vec<u8>)],
    encoded_data_length: usize,
    from_cache: bool,
    network_metadata: &moli_fetch::NetworkResponseMetadata,
    network_extra_info_available: bool,
    resource_type: DevToolsNetworkResourceType,
) {
    if from_cache {
        emit_request_served_from_cache(out, session_id, request_id);
    }
    emit_response_started(
        out,
        session_id,
        request_id,
        frame_id,
        loader_id,
        timestamp,
        final_url,
        status,
        status_text,
        None,
        response_headers,
        encoded_data_length,
        from_cache,
        network_metadata,
        network_extra_info_available,
        resource_type,
        &[],
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_response_started(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    final_url: &Url,
    status: u16,
    status_text: Option<&str>,
    response_mime_type: Option<&str>,
    response_headers: &[(String, Vec<u8>)],
    encoded_data_length: usize,
    from_cache: bool,
    network_metadata: &moli_fetch::NetworkResponseMetadata,
    has_extra_info: bool,
    resource_type: DevToolsNetworkResourceType,
    blocked_intercepts: &[DevToolsNetworkInterceptId],
    fetch_request_id: Option<&str>,
) {
    emit_cdp_network_automation_event(
        out,
        AutomationEvent::NetworkResponseStarted(NetworkRequestEvent {
            load_metadata: None,
            target_id: DevToolsTargetId::from(frame_id),
            frame_id: (!frame_id.is_empty()).then(|| DevToolsFrameId::from(frame_id)),
            request_id: DevToolsRequestId::from(request_id),
            loader_id: Some(DevToolsLoaderId::from(loader_id)),
            url: final_url.as_str().to_owned(),
            document_url: None,
            method: None,
            request_headers: Vec::new(),
            request_body: None,
            request_initiator_type: None,
            bidi_request_initiator_type: None,
            redirect_response: None,
            redirect_has_extra_info: false,
            request_cookie_report: None,
            resource_type: Some(resource_type),
            timestamp: Some(timestamp),
            wall_time: None,
            status: Some(status),
            status_text: status_text.map(str::to_owned),
            response_headers: response_headers.to_vec(),
            response_mime_type: response_mime_type.map(str::to_owned),
            response_connection: network_metadata.connection.clone(),
            response_protocol: network_metadata
                .negotiated_http_version
                .map(|version| version.protocol_name().to_owned()),
            encoded_data_length: Some(if from_cache { 0 } else { encoded_data_length }),
            from_cache,
            has_extra_info,
            error_text: None,
            loading_failed_canceled: false,
            blocked_intercepts: blocked_intercepts.to_vec(),
            fetch_request_id: fetch_request_id.map(DevToolsFetchRequestId::from),
            network_id: None,

            auth_challenge: None,
        }),
        session_id,
    );
}

// CDP keeps the size exposed to the page separate from bytes transferred.
// DevTools uses a zero transfer size to recognize a cached response.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BodyLengths {
    pub(super) data: usize,
    pub(super) encoded: usize,
}

impl BodyLengths {
    pub(crate) fn new(data: usize, from_cache: bool) -> Self {
        Self {
            data,
            encoded: if from_cache { 0 } else { data },
        }
    }
}

pub(crate) fn emit_body_finished(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    lengths: BodyLengths,
    resource_type: DevToolsNetworkResourceType,
) {
    emit_data_received(
        out,
        session_id,
        request_id,
        timestamp,
        lengths.data,
        lengths.encoded,
    );
    emit_loading_finished(
        out,
        session_id,
        request_id,
        frame_id,
        loader_id,
        timestamp,
        lengths.encoded,
        resource_type,
    );
}

pub(crate) fn emit_loading_finished(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    encoded_data_length: usize,
    resource_type: DevToolsNetworkResourceType,
) {
    emit_cdp_network_automation_event(
        out,
        AutomationEvent::NetworkResponseCompleted(NetworkRequestEvent {
            load_metadata: None,
            target_id: DevToolsTargetId::from(frame_id),
            frame_id: (!frame_id.is_empty()).then(|| DevToolsFrameId::from(frame_id)),
            request_id: DevToolsRequestId::from(request_id),
            loader_id: Some(DevToolsLoaderId::from(loader_id)),
            url: String::new(),
            document_url: None,
            method: None,
            request_headers: Vec::new(),
            request_body: None,
            request_initiator_type: None,
            bidi_request_initiator_type: None,
            redirect_response: None,
            redirect_has_extra_info: false,
            request_cookie_report: None,
            resource_type: Some(resource_type),
            timestamp: Some(timestamp),
            wall_time: None,
            status: None,
            status_text: None,
            response_headers: Vec::new(),
            response_mime_type: None,
            response_connection: None,
            response_protocol: None,
            encoded_data_length: Some(encoded_data_length),
            from_cache: false,
            has_extra_info: false,
            error_text: None,
            loading_failed_canceled: false,
            blocked_intercepts: Vec::new(),
            fetch_request_id: None,
            network_id: None,

            auth_challenge: None,
        }),
        session_id,
    );
}

pub(crate) fn emit_event_source_message_received(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
    event_name: &str,
    event_id: &str,
    data: &str,
) {
    out.push_protocol_event(BackgroundProtocolEvent::immediate_event(
        LocalCdpEvent::NetworkEventSourceMessageReceived,
        json!({
            "requestId": request_id,
            "timestamp": timestamp,
            "eventName": event_name,
            "eventId": event_id,
            "data": data,
        }),
        session_id,
    ));
}

pub(crate) fn emit_request_served_from_cache(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
) {
    out.push_protocol_event(BackgroundProtocolEvent::immediate_event(
        LocalCdpEvent::NetworkRequestServedFromCache,
        json!({ "requestId": request_id }),
        session_id,
    ));
}

pub(crate) fn emit_data_received(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
    data_length: usize,
    encoded_data_length: usize,
) {
    if data_length == 0 && encoded_data_length == 0 {
        return;
    }
    out.push_protocol_event(BackgroundProtocolEvent::immediate_event(
        LocalCdpEvent::NetworkDataReceived,
        json!({
            "requestId": request_id,
            "timestamp": timestamp,
            "dataLength": data_length,
            "encodedDataLength": encoded_data_length,
        }),
        session_id,
    ));
}

pub(crate) fn emit_loading_failed(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    frame_id: &str,
    loader_id: &str,
    timestamp: f64,
    error_text: &str,
    resource_type: DevToolsNetworkResourceType,
) {
    emit_cdp_network_automation_event(
        out,
        AutomationEvent::NetworkFetchError(NetworkRequestEvent {
            load_metadata: None,
            target_id: DevToolsTargetId::from(frame_id),
            frame_id: (!frame_id.is_empty()).then(|| DevToolsFrameId::from(frame_id)),
            request_id: DevToolsRequestId::from(request_id),
            loader_id: Some(DevToolsLoaderId::from(loader_id)),
            url: String::new(),
            document_url: None,
            method: None,
            request_headers: Vec::new(),
            request_body: None,
            request_initiator_type: None,
            bidi_request_initiator_type: None,
            redirect_response: None,
            redirect_has_extra_info: false,
            request_cookie_report: None,
            resource_type: Some(resource_type),
            timestamp: Some(timestamp),
            wall_time: None,
            status: None,
            status_text: None,
            response_headers: Vec::new(),
            response_mime_type: None,
            response_connection: None,
            response_protocol: None,
            encoded_data_length: None,
            from_cache: false,
            has_extra_info: false,
            error_text: Some(error_text.to_owned()),
            loading_failed_canceled: loading_failed_canceled(error_text),
            blocked_intercepts: Vec::new(),
            fetch_request_id: None,
            network_id: None,

            auth_challenge: None,
        }),
        session_id,
    );
}

// These objects contain fixed fields plus optional metadata appended by
// the caller. Allocate the map once and move prepared subtrees directly
// into their original positions, including request and response headers.
macro_rules! event_fields {
    ($extra:expr; $($key:literal: $value:expr),+ $(,)?) => {{
        let mut fields = serde_json::Map::with_capacity([$($key),+].len() + $extra);
        $(fields.insert($key.to_owned(), Value::from($value));)+
        Value::Object(fields)
    }};
}

pub(crate) fn emit_cdp_network_automation_event(
    out: &mut impl CdpNetworkAutomationEventSink,
    event: AutomationEvent,
    session_id: Option<&str>,
) {
    match event {
        AutomationEvent::NetworkBeforeRequestSent(network_event) => {
            emit_network_before_request_sent(out, network_event, session_id, None, true);
        }
        AutomationEvent::NetworkResponseStarted(network_event) => {
            let params = {
                let content_type =
                    response_header_value(&network_event.response_headers, "content-type");
                let response_mime_type = network_event
                    .response_mime_type
                    .clone()
                    .or_else(|| match network_event.resource_type {
                        Some(DevToolsNetworkResourceType::Document) => {
                            moli_web_mime::navigation_response_mime_type_from_headers(
                                &network_event.response_headers,
                            )
                        }
                        _ => None,
                    })
                    .or_else(|| content_type.clone())
                    .unwrap_or_default();
                let charset = mime_charset(content_type.as_deref().unwrap_or(&response_mime_type))
                    .unwrap_or_default();
                let response_protocol =
                    network_event.response_protocol.clone().unwrap_or_else(|| {
                        Url::parse(&network_event.url)
                            .ok()
                            .map(|url| response_protocol_for_url(&url).to_owned())
                            .unwrap_or_default()
                    });
                let connection = network_event.response_connection.as_deref();
                let status = network_event.status.unwrap_or_default();
                let connection_fields = connection.map_or(0, |conn| {
                    usize::from(conn.timing.is_some())
                        + usize::from(conn.tls.is_some())
                        + 2 * usize::from(conn.peer.is_some())
                });
                let mut response = event_fields!(connection_fields;
                    "url": network_event.url.as_str(),
                    "status": status,
                    "statusText": network_event
                        .status_text
                        .as_deref()
                        .unwrap_or_else(|| http_status_text(status)),
                    "headers": Value::Object(headers_as_json_object(&network_event.response_headers)),
                    "mimeType": response_mime_type,
                    "charset": charset,
                    "connectionReused": false,
                    "connectionId": 0,
                    "encodedDataLength": network_event.encoded_data_length.unwrap_or_default(),
                    "fromDiskCache": network_event.from_cache,
                    "securityState": "secure",
                    "protocol": response_protocol,
                );
                apply_connection_metadata(&mut response, connection);
                let extra = usize::from(network_event.frame_id.is_some())
                    + usize::from(network_event.fetch_request_id.is_some());
                let mut params = event_fields!(extra;
                    "requestId": network_event.request_id.as_str(),
                    "loaderId": network_event.loader_id.as_ref().map(|id| id.as_str()).unwrap_or(""),
                    "timestamp": network_event.timestamp.unwrap_or_default(),
                    "type": network_event
                        .resource_type
                        .map(DevToolsNetworkResourceType::as_cdp_type)
                        .unwrap_or_default(),
                    "response": response,
                    "hasExtraInfo": network_event.has_extra_info,
                );
                if let Some(frame_id) = network_event.frame_id.as_ref() {
                    params["frameId"] = json!(frame_id.as_str());
                }
                if let Some(fetch_request_id) = network_event.fetch_request_id.as_ref() {
                    params["__moliFetchRequestId"] = json!(fetch_request_id.as_str());
                }
                params
            };
            out.push_network_automation_event(
                LocalCdpEvent::NetworkResponseReceived,
                params,
                session_id,
                AutomationEvent::NetworkResponseStarted(network_event),
            );
        }
        AutomationEvent::NetworkResponseCompleted(network_event) => {
            let params = json!({
                "requestId": network_event.request_id.as_str(),
                "timestamp": network_event.timestamp.unwrap_or_default(),
                "encodedDataLength": network_event.encoded_data_length.unwrap_or_default(),
            });
            out.push_network_automation_event(
                LocalCdpEvent::NetworkLoadingFinished,
                params,
                session_id,
                AutomationEvent::NetworkResponseCompleted(network_event),
            );
        }
        AutomationEvent::NetworkFetchError(network_event) => {
            let params = json!({
                "requestId": network_event.request_id.as_str(),
                "timestamp": network_event.timestamp.unwrap_or_default(),
                "type": network_event
                    .resource_type
                    .map(DevToolsNetworkResourceType::as_cdp_type)
                    .unwrap_or_default(),
                "errorText": network_event.error_text.as_deref().unwrap_or_default(),
                "canceled": network_event.loading_failed_canceled,
            });
            out.push_network_automation_event(
                LocalCdpEvent::NetworkLoadingFailed,
                params,
                session_id,
                AutomationEvent::NetworkFetchError(network_event),
            );
        }
        AutomationEvent::NetworkAuthRequired(network_event) => {
            let params = fetch_auth_required_params(&network_event);
            out.push_network_automation_event(
                LocalCdpEvent::FetchAuthRequired,
                params,
                session_id,
                AutomationEvent::NetworkAuthRequired(network_event),
            );
        }
        AutomationEvent::RequestPaused(network_event) => {
            let params = fetch_request_paused_params(&network_event);
            out.push_network_automation_event(
                LocalCdpEvent::FetchRequestPaused,
                params,
                session_id,
                AutomationEvent::RequestPaused(network_event),
            );
        }
        _ => {}
    }
}

pub(super) fn emit_network_before_request_sent(
    out: &mut impl CdpNetworkAutomationEventSink,
    network_event: NetworkRequestEvent,
    session_id: Option<&str>,
    max_post_data_size: Option<usize>,
    include_cookie_header_from_access_report: bool,
) {
    let cookie_header_report = include_cookie_header_from_access_report
        .then_some(network_event.request_cookie_report.as_ref())
        .flatten();
    let resource_type = network_event
        .resource_type
        .unwrap_or(DevToolsNetworkResourceType::Other);
    // Network only advertises the presence of Blob/File uploads. Fetch
    // interception still needs the original bytes, including multipart data.
    let body = network_event.request_body.as_ref().filter(|body| {
        !body.has_blob_upload() && max_post_data_size.is_none_or(|max| body.len() <= max)
    });
    let mut request = cdp_request_payload(
        &network_event.url,
        network_event.method.as_deref().unwrap_or_default(),
        &network_event.request_headers,
        body,
        cookie_header_report,
        resource_type,
        network_event.load_metadata,
    );
    if body.is_none() && network_event.request_body.is_some() {
        request["hasPostData"] = Value::Bool(true);
    }
    // Chromium reports an empty subresource upload as one empty entry.
    if let Some(body) = body
        && (!body.is_empty() || resource_type != DevToolsNetworkResourceType::Document)
    {
        insert_post_data_entries(&mut request, body);
    }
    let extra = usize::from(network_event.frame_id.is_some())
        + usize::from(network_event.redirect_response.is_some())
        + usize::from(cookie_header_report.is_some())
        + usize::from(network_event.bidi_request_initiator_type.is_some())
        + usize::from(network_event.fetch_request_id.is_some());
    let mut params = event_fields!(extra;
        "requestId": network_event.request_id.as_str(),
        "loaderId": network_event.loader_id.as_ref().map(|id| id.as_str()).unwrap_or(""),
        "documentURL": network_event.document_url.as_deref().unwrap_or_default(),
        "request": request,
        "timestamp": network_event.timestamp.unwrap_or_default(),
        "wallTime": network_event.wall_time.unwrap_or_default(),
        "initiator": json!({"type": network_event.request_initiator_type.as_deref().unwrap_or("other")}),
        "redirectHasExtraInfo": network_event.redirect_has_extra_info,
        "type": resource_type.as_cdp_type(),
        "hasUserGesture": false,
    );
    if let Some(frame_id) = network_event.frame_id.as_ref() {
        params["frameId"] = json!(frame_id.as_str());
    }
    if let Some(redirect_response) = network_event.redirect_response.as_ref() {
        params["redirectResponse"] = network_redirect_response_payload(redirect_response);
    }
    if let Some(cookie_access_report) = cookie_header_report {
        params["cookieAccessReport"] = cookie_query_report_to_json(cookie_access_report);
    }
    if let Some(bidi_request_initiator_type) = network_event.bidi_request_initiator_type.as_ref() {
        params["__moliRequestInitiatorType"] = json!(bidi_request_initiator_type);
    }
    if let Some(fetch_request_id) = network_event.fetch_request_id.as_ref() {
        params["__moliFetchRequestId"] = json!(fetch_request_id.as_str());
    }
    out.push_network_automation_event(
        LocalCdpEvent::NetworkRequestWillBeSent,
        params,
        session_id,
        AutomationEvent::NetworkBeforeRequestSent(network_event),
    );
}

pub fn fetch_auth_required_params(network_event: &NetworkRequestEvent) -> Value {
    let mut params = json!({
        "requestId": network_event.request_id.as_str(),
        "frameId": network_event.frame_id.as_ref().map(|id| id.as_str()).unwrap_or(""),
        "request": null,
        "resourceType": network_event
            .resource_type
            .unwrap_or(DevToolsNetworkResourceType::Other)
            .as_cdp_type(),
        "authChallenge": fetch_auth_challenge_payload(network_event),
    });
    params["request"] = fetch_request_payload(network_event);
    params
}

pub fn fetch_request_paused_params(network_event: &NetworkRequestEvent) -> Value {
    let mut params = json!({
        "requestId": network_event.request_id.as_str(),
        "frameId": network_event.frame_id.as_ref().map(|id| id.as_str()).unwrap_or(""),
        "request": null,
        "resourceType": network_event
            .resource_type
            .unwrap_or(DevToolsNetworkResourceType::Other)
            .as_cdp_type(),
    });
    params["request"] = fetch_request_payload(network_event);
    if let Some(network_id) = network_event.network_id.as_ref() {
        params["networkId"] = json!(network_id.as_str());
    }
    if let Some(status) = network_event.status {
        params["responseStatusCode"] = json!(status);
        params["responseHeaders"] = Value::Array(
            network_event
                .response_headers
                .iter()
                .map(|(name, value)| json!({ "name": name, "value": moli_fetch::decode_header_value(value) }))
                .collect(),
        );
        if let Some(status_text) = network_event.status_text.as_ref() {
            params["responseStatusText"] = json!(status_text);
        }
    }
    if !network_event.blocked_intercepts.is_empty() {
        params["__moliBlockedInterceptors"] = Value::Array(
            network_event
                .blocked_intercepts
                .iter()
                .map(|intercept| Value::from(intercept.as_str()))
                .collect(),
        );
    }
    params
}

fn fetch_request_payload(network_event: &NetworkRequestEvent) -> Value {
    let mut request = cdp_request_payload(
        &network_event.url,
        network_event.method.as_deref().unwrap_or_default(),
        &network_event.request_headers,
        network_event.request_body.as_ref(),
        network_event.request_cookie_report.as_ref(),
        network_event
            .resource_type
            .unwrap_or(DevToolsNetworkResourceType::Other),
        network_event.load_metadata,
    );
    // An empty Blob still reaches Fetch as a body element, unlike empty text.
    if let Some(body) = network_event.request_body.as_ref()
        && (!body.is_empty() || body.has_blob_upload())
    {
        insert_post_data_entries(&mut request, body);
    }

    request
}

fn insert_post_data_entries(request: &mut Value, body: &NetworkRequestBody) {
    let entry = [(
        "bytes".to_owned(),
        Value::String(moli_base64::encode(body.bytes())),
    )];
    request["postDataEntries"] = Value::Array(vec![Value::Object(entry.into_iter().collect())]);
}

pub(crate) fn cdp_request_payload(
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: Option<&NetworkRequestBody>,
    cookie_report: Option<&moli_cookie_jar::StoredCookieQueryReport>,
    resource_type: DevToolsNetworkResourceType,
    load_metadata: Option<RequestLoadMetadata>,
) -> Value {
    let load_metadata = load_metadata.unwrap_or_else(|| {
        RequestLoadMetadata::new(
            default_request_priority(resource_type),
            moli_fetch::DEFAULT_REFERRER_POLICY,
        )
    });
    let initial_priority = match load_metadata.initial_priority {
        ResourceLoadPriority::VeryLow => "VeryLow",
        ResourceLoadPriority::Low => "Low",
        ResourceLoadPriority::Medium => "Medium",
        ResourceLoadPriority::High => "High",
        ResourceLoadPriority::VeryHigh => "VeryHigh",
    };
    // Request events can carry both postData and postDataEntries.
    let mut request = event_fields!(2 * usize::from(body.is_some());
        "url": url,
        "method": method,
        "headers": Value::Object(request_headers_as_json_object(headers, cookie_report)),
        "hasPostData": body.is_some(),
        "initialPriority": initial_priority,
        "referrerPolicy": load_metadata.referrer_policy,
    );
    if let Some(body) = body
        && !(body.has_blob_upload() && body.is_empty())
    {
        request["postData"] = Value::String(body.text().into_owned());
    }
    request
}

// Some producers only retain the DevTools classification and wire headers.
fn default_request_priority(resource_type: DevToolsNetworkResourceType) -> ResourceLoadPriority {
    let request_type = match resource_type {
        DevToolsNetworkResourceType::Document => return ResourceLoadPriority::VeryHigh,
        DevToolsNetworkResourceType::Stylesheet => RequestResourceType::CssStyleSheet,
        DevToolsNetworkResourceType::Image => RequestResourceType::Image,
        DevToolsNetworkResourceType::Media => RequestResourceType::Media,
        DevToolsNetworkResourceType::Font => RequestResourceType::Font,
        DevToolsNetworkResourceType::Script => RequestResourceType::Script,
        DevToolsNetworkResourceType::TextTrack => RequestResourceType::TextTrack,
        DevToolsNetworkResourceType::Prefetch => RequestResourceType::LinkPrefetch,
        DevToolsNetworkResourceType::Manifest => RequestResourceType::Manifest,
        DevToolsNetworkResourceType::Ping => RequestResourceType::Ping,
        DevToolsNetworkResourceType::CspViolationReport => RequestResourceType::CspReport,
        _ => RequestResourceType::Raw,
    };
    request_type.default_load_priority()
}

fn fetch_auth_challenge_payload(network_event: &NetworkRequestEvent) -> Value {
    if let Some(challenge) = network_event.auth_challenge.as_ref() {
        return json!({
            "origin": challenge.origin,
            "source": challenge.source,
            "scheme": challenge.scheme,
            "realm": challenge.realm,
        });
    }
    json!({
        "origin": "",
        "source": "Server",
        "scheme": "",
        "realm": "",
    })
}

pub(crate) fn emit_websocket_created(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    url: &Url,
) {
    out.push_websocket_created(session_id, request_id, url);
}

pub(crate) fn emit_websocket_will_send_handshake_request(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
    request_headers: &[(String, String)],
) {
    out.push_websocket_will_send_handshake_request(
        session_id,
        request_id,
        timestamp,
        request_headers_as_json_object(request_headers, None),
    );
}

pub(crate) fn emit_websocket_handshake_response_received(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
    status: u16,
    response_headers: &[(String, Vec<u8>)],
) {
    out.push_websocket_handshake_response_received(
        session_id,
        request_id,
        timestamp,
        status,
        http_status_text(status),
        headers_as_json_object(response_headers),
    );
}

pub(crate) fn emit_websocket_frame(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
    direction: WebSocketFrameDirection,
    opcode: WebSocketFrameOpcode,
    payload_length: usize,
) {
    out.push_websocket_frame(
        session_id,
        request_id,
        timestamp,
        direction,
        opcode,
        payload_length,
    );
}

pub(crate) fn emit_websocket_frame_error(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
    error_message: &str,
) {
    out.push_protocol_event(BackgroundProtocolEvent::immediate_event(
        LocalCdpEvent::NetworkWebSocketFrameError,
        json!({
            "requestId": request_id,
            "timestamp": timestamp,
            "errorMessage": error_message,
        }),
        session_id,
    ));
}

pub(crate) fn emit_websocket_closed(
    out: &mut impl CdpNetworkAutomationEventSink,
    session_id: Option<&str>,
    request_id: &str,
    timestamp: f64,
) {
    out.push_protocol_event(BackgroundProtocolEvent::immediate_event(
        LocalCdpEvent::NetworkWebSocketClosed,
        json!({
            "requestId": request_id,
            "timestamp": timestamp,
        }),
        session_id,
    ));
}

pub(crate) fn headers_as_json_object(
    headers: &[(String, Vec<u8>)],
) -> serde_json::Map<String, Value> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                Value::String(moli_fetch::decode_header_value(value).into_owned()),
            )
        })
        .collect()
}

fn request_cookie_header_value(
    cookie_access_report: Option<&moli_cookie_jar::StoredCookieQueryReport>,
) -> Option<String> {
    let report = cookie_access_report?;
    if report.included_cookies.is_empty() {
        return None;
    }
    Some(
        report
            .included_cookies
            .iter()
            .map(|entry| format!("{}={}", entry.cookie.name, entry.cookie.value))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

pub(crate) fn request_headers_as_json_object(
    headers: &[(String, String)],
    cookie_access_report: Option<&moli_cookie_jar::StoredCookieQueryReport>,
) -> serde_json::Map<String, Value> {
    let synthesized_cookie_header = request_cookie_header_value(cookie_access_report);
    let mut json_headers = serde_json::Map::with_capacity(
        headers.len() + usize::from(synthesized_cookie_header.is_some()),
    );
    for (name, value) in headers {
        if synthesized_cookie_header.is_some() && name.eq_ignore_ascii_case("cookie") {
            continue;
        }
        json_headers.insert(name.clone(), Value::String(value.clone()));
    }
    if let Some(cookie_header) = synthesized_cookie_header {
        json_headers.insert("Cookie".to_owned(), Value::String(cookie_header));
    }
    json_headers
}

#[cfg(test)]
pub(crate) fn build_response_payload(
    url: &Url,
    status: u16,
    response_headers: &[(String, Vec<u8>)],
    encoded_data_length: usize,
) -> Value {
    build_response_payload_with_status_text(
        url,
        status,
        None,
        response_headers,
        encoded_data_length,
        false,
    )
}

pub(crate) fn build_response_payload_with_status_text(
    url: &Url,
    status: u16,
    status_text: Option<&str>,
    response_headers: &[(String, Vec<u8>)],
    encoded_data_length: usize,
    from_cache: bool,
) -> Value {
    let mime_type = response_header_value(response_headers, "content-type").unwrap_or_default();
    let status_text = status_text.unwrap_or_else(|| http_status_text(status));
    json!({
        "url": url.as_str(),
        "status": status,
        "statusText": status_text,
        "headers": headers_as_json_object(response_headers),
        "mimeType": mime_type,
        "charset": mime_charset(&mime_type).unwrap_or_default(),
        "connectionReused": false,
        "connectionId": 0,
        "encodedDataLength": encoded_data_length,
        "fromDiskCache": from_cache,
        "securityState": "secure",
        "protocol": response_protocol_for_url(url),
    })
}

fn apply_connection_metadata(
    response: &mut Value,
    connection: Option<&moli_fetch::NetworkConnectionInfo>,
) {
    let Some(connection) = connection else {
        return;
    };
    if let Some(id) = connection.id {
        response["connectionId"] = json!(id);
    }
    response["connectionReused"] = json!(connection.reused);
    if let Some(timing) = &connection.timing {
        response["timing"] = resource_timing(timing, connection.reused);
    }
    if let Some(tls) = connection.tls.as_deref() {
        response["securityDetails"] = json!({
            "protocol": tls.protocol,
            "keyExchange": "",
            "cipher": tls.cipher,
            "certificateId": 0,
            "subjectName": tls.subject_name,
            "sanList": tls.san_list,
            "issuer": tls.issuer,
            "validFrom": tls.valid_from,
            "validTo": tls.valid_to,
            "signedCertificateTimestampList": [],
            "certificateTransparencyCompliance": "unknown",
            "encryptedClientHello": false,
        });
    }
    if let Some(peer) = connection.peer {
        let address = match peer.ip() {
            std::net::IpAddr::V4(ip) => ip.to_string(),
            std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        };
        response["remoteIPAddress"] = Value::String(address);
        response["remotePort"] = json!(peer.port());
    }
}

pub(super) fn event_time_seconds(start: std::time::Instant) -> f64 {
    moli_time::monotonic_epoch_millis_at(start) / 1000.0
}

fn resource_timing(timing: &moli_fetch::NetworkResponseTiming, reused: bool) -> Value {
    // CDP uses monotonic seconds for the origin, millisecond offsets for
    // individual phases, and -1 for operations skipped on this hop.
    let ms = |micros: u64| micros as f64 / 1000.0;
    let dns = !reused && timing.dns_end_us != 0;
    let connect = !reused && timing.connect_end_us != 0;
    let tls = connect && timing.tls_end_us != 0;
    event_fields!(0;
        "requestTime": event_time_seconds(timing.request_start),
        "proxyStart": -1,
        "proxyEnd": -1,
        "dnsStart": if dns { 0.0 } else { -1.0 },
        "dnsEnd": if dns { ms(timing.dns_end_us) } else { -1.0 },
        "connectStart": if connect { ms(timing.dns_end_us) } else { -1.0 },
        "connectEnd": if connect { ms(timing.connect_end_us.max(timing.tls_end_us)) } else { -1.0 },
        "sslStart": if tls { ms(timing.connect_end_us) } else { -1.0 },
        "sslEnd": if tls { ms(timing.tls_end_us) } else { -1.0 },
        "workerStart": -1,
        "workerReady": -1,
        "workerFetchStart": -1,
        "workerRespondWithSettled": -1,
        "sendStart": ms(timing.send_start_us),
        "sendEnd": ms(timing.send_end_us),
        "pushStart": 0,
        "pushEnd": 0,
        "receiveHeadersStart": ms(timing.headers_start_us),
        "receiveHeadersEnd": ms(timing.headers_end_us),
    )
}

fn network_redirect_response_payload(response: &NetworkRedirectResponseEvent) -> Value {
    if let Ok(url) = Url::parse(&response.url) {
        let mut payload = build_response_payload_with_status_text(
            &url,
            response.status,
            response.status_text.as_deref(),
            &response.response_headers,
            response.encoded_data_length,
            response.from_cache,
        );
        if let Some(protocol) = response.response_protocol.as_ref() {
            payload["protocol"] = json!(protocol);
        }
        apply_connection_metadata(&mut payload, response.response_connection.as_deref());
        return payload;
    }
    let mime_type =
        response_header_value(&response.response_headers, "content-type").unwrap_or_default();
    let status_text = response
        .status_text
        .as_deref()
        .unwrap_or_else(|| http_status_text(response.status));
    json!({
        "url": response.url,
        "status": response.status,
        "statusText": status_text,
        "headers": headers_as_json_object(&response.response_headers),
        "mimeType": mime_type,
        "charset": mime_charset(&mime_type).unwrap_or_default(),
        "connectionReused": false,
        "connectionId": 0,
        "encodedDataLength": response.encoded_data_length,
        "fromDiskCache": response.from_cache,
        "securityState": "secure",
        "protocol": "",
    })
}

fn response_protocol_for_url(url: &Url) -> &str {
    match url.scheme() {
        "http" | "https" => "http/1.1",
        scheme => scheme,
    }
}

#[cfg(test)]
mod tests {
    use moli_core::page::{
        PendingSubresourceFetchInfo, SubresourceRequestInitiatorType, SubresourceResourceType,
    };
    use serde_json::{Value, json};
    use url::Url;

    use crate::automation::{
        AutomationEvent, DevToolsFrameId, DevToolsLoaderId, DevToolsNetworkInterceptId,
        DevToolsNetworkResourceType, DevToolsRequestId, DevToolsTargetId, NetworkRequestBody,
        NetworkRequestEvent,
    };
    use crate::domains::network::TargetSubresourceFetchPauseNetworkOutput;

    use super::{
        NET_ERR_ABORTED_ERROR_TEXT, build_response_payload, emit_body_finished,
        emit_cdp_network_automation_event, emit_loading_failed, emit_request_will_be_sent,
        emit_response_received, fetch_subresource_initial_request_network_events,
    };

    #[test]
    fn request_payload_preserves_empty_headers_and_distinguishes_an_empty_body() {
        let request = |headers: &[(String, String)], body| {
            super::cdp_request_payload(
                "https://example.test/submit",
                "POST",
                headers,
                body,
                None,
                DevToolsNetworkResourceType::Fetch,
                None,
            )
        };
        let no_body = request(&[], None);
        assert_eq!(no_body["headers"], json!({}));
        assert_eq!(no_body["hasPostData"], false);
        assert!(no_body.get("postData").is_none());

        let empty = NetworkRequestBody::from(bytes::Bytes::new());
        let empty_body = request(&[("X-Token".into(), "123".into())], Some(&empty));
        assert_eq!(empty_body["headers"], json!({ "X-Token": "123" }));
        assert_eq!(empty_body["hasPostData"], true);
        assert_eq!(empty_body["postData"], "");
    }

    #[test]
    fn post_data_entries_preserve_binary_uploads_above_four_mib() {
        let mut bytes = vec![0xff; 4 * 1024 * 1024 + 1];
        bytes[0] = 0;
        let body = NetworkRequestBody::from(bytes::Bytes::from(bytes));
        let mut request = json!({});
        super::insert_post_data_entries(&mut request, &body);
        let entry = request["postDataEntries"][0]["bytes"].as_str().unwrap();
        assert!(moli_base64::decode(entry).unwrap() == body.as_ref());
    }

    #[test]
    fn request_events_carry_the_upload_as_post_data_entries() {
        let binary = b"\0\xff\xc3(\x80A";
        let one_entry = |bytes: &str| json!([{ "bytes": bytes }]);
        for (name, text, bytes, network, fetch) in [
            ("no body", None, None, None, None),
            (
                "text",
                Some("body"),
                Some(&b"body"[..]),
                Some(one_entry("Ym9keQ==")),
                Some(one_entry("Ym9keQ==")),
            ),
            (
                "not UTF-8",
                Some("\0\u{fffd}\u{fffd}(\u{fffd}A"),
                Some(&binary[..]),
                Some(one_entry("AP/DKIBB")),
                Some(one_entry("AP/DKIBB")),
            ),
            ("empty", Some(""), Some(&b""[..]), Some(one_entry("")), None),
        ] {
            let url = Url::parse("https://example.test/submit").unwrap();
            let bytes = bytes.map(bytes::Bytes::from_static);
            let mut events = Vec::new();
            emit_request_will_be_sent(
                &mut events,
                Some("SID-1"),
                None,
                "REQ-1",
                "FRAME-1",
                "LOADER-1",
                1.0,
                &url,
                &url,
                "POST",
                bytes.map(NetworkRequestBody::from),
                &[],
                DevToolsNetworkResourceType::Fetch,
                None,
                SubresourceRequestInitiatorType::Script,
                None,
                false,
                None,
                true,
                &[],
            );
            let (message, sidecar) = events.remove(0).into_parts();
            let Some(AutomationEvent::NetworkBeforeRequestSent(event)) = sidecar else {
                panic!("{name}: expected the request event");
            };
            assert_eq!(message["params"]["request"]["postData"].as_str(), text);
            assert_eq!(
                message["params"]["request"].get("postDataEntries"),
                network.as_ref(),
                "Network, {name}"
            );
            for params in [
                super::fetch_request_paused_params(&event),
                super::fetch_auth_required_params(&event),
            ] {
                assert_eq!(
                    params["request"].get("postDataEntries"),
                    fetch.as_ref(),
                    "Fetch, {name}"
                );
            }
        }
    }

    fn protocol_messages_from_background_events(
        events: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> Vec<Value> {
        events
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect()
    }

    #[test]
    fn admission_cookie_snapshot_stays_in_bidi_sidecar_until_transport_is_observed() {
        let url = Url::parse("https://example.test/app.js").unwrap();
        let mut jar = moli_cookie_jar::BrowserCookieStore::default();
        jar.set_document_cookie(&url, "fixture=one; Path=/");
        let report = jar.cookie_access_report_for_request(
            &url,
            moli_cookie_jar::NetworkCookieRequestContext::subresource("GET")
                .with_initiator_url(&url, &url),
        );
        assert_eq!(report.included_cookies.len(), 1);
        for transport_observed in [false, true] {
            let mut events = Vec::new();
            emit_request_will_be_sent(
                &mut events,
                Some("SID-1"),
                None,
                "REQ-1",
                "FRAME-1",
                "LOADER-1",
                1.0,
                &url,
                &url,
                "GET",
                None,
                &[],
                DevToolsNetworkResourceType::Script,
                None,
                SubresourceRequestInitiatorType::Script,
                None,
                false,
                Some(&report),
                transport_observed,
                &[],
            );
            assert_eq!(events.len(), if transport_observed { 2 } else { 1 });
            let (message, automation) = events.remove(0).into_parts();
            if transport_observed {
                assert_eq!(
                    message["params"]["request"]["headers"]["Cookie"],
                    "fixture=one"
                );
            } else {
                assert!(
                    message["params"]["request"]["headers"]
                        .get("Cookie")
                        .is_none()
                );
                assert!(message["params"].get("cookieAccessReport").is_none());
            }
            let Some(AutomationEvent::NetworkBeforeRequestSent(event)) = automation else {
                panic!("BiDi must retain its request metadata independently of CDP JSON");
            };
            assert_eq!(event.request_cookie_report, Some(report.clone()));
        }
    }

    #[test]
    fn response_payload_mime_type_uses_http_header_name_matching() {
        let payload = build_response_payload(
            &Url::parse("https://example.test/").unwrap(),
            200,
            &[
                ("Content-Type".to_owned(), b"text/html".to_vec()),
                ("Bad Header".to_owned(), b"ignored".to_vec()),
            ],
            0,
        );

        assert_eq!(payload["mimeType"], "text/html");
    }

    #[test]
    fn response_payload_protocol_uses_http_version_for_http_urls() {
        for url in [
            Url::parse("http://example.test/").unwrap(),
            Url::parse("https://example.test/").unwrap(),
        ] {
            let payload = build_response_payload(&url, 200, &[], 0);
            assert_eq!(payload["protocol"], "http/1.1");
        }
    }

    #[test]
    fn response_payload_protocol_preserves_non_http_scheme() {
        let payload =
            build_response_payload(&Url::parse("data:text/plain,ok").unwrap(), 200, &[], 0);

        assert_eq!(payload["protocol"], "data");
    }

    #[test]
    fn fetch_pause_network_output_emits_initial_request_with_network_id() {
        let info = PendingSubresourceFetchInfo {
            load_metadata: None,
            internal_id: 1,
            network_request_handle: None,
            frame_id: Some("FRAME-1".to_owned()),
            document_url: Url::parse("https://example.test/page").unwrap(),
            url: Url::parse("https://example.test/api").unwrap(),
            websocket_socket_id: None,
            method: "POST".to_owned(),
            request_headers: vec![("x-test".to_owned(), "1".to_owned())].into(),
            request_body: Some(bytes::Bytes::from_static(b"body").into()),
            resource_type: SubresourceResourceType::Fetch,
            request_cookie_report: None,
        };
        let output = TargetSubresourceFetchPauseNetworkOutput::from_pending_fetch_info(
            "REQ-42".to_owned(),
            "FRAME-1".to_owned(),
            "LOADER-1".to_owned(),
            42.0,
            info.document_url.clone(),
            &info,
        );

        let events = fetch_subresource_initial_request_network_events(Some("SID-1"), None, &output);
        assert_eq!(events.len(), 1);
        let (message, sidecar) = events.into_iter().next().unwrap().into_parts();
        let out = [message];

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["sessionId"], json!("SID-1"));
        assert_eq!(out[0]["method"], json!("Network.requestWillBeSent"));
        assert_eq!(out[0]["params"]["requestId"], json!("REQ-42"));
        assert_eq!(out[0]["params"]["frameId"], json!("FRAME-1"));
        assert_eq!(out[0]["params"]["loaderId"], json!("LOADER-1"));
        assert_eq!(
            out[0]["params"]["request"]["url"],
            json!("https://example.test/api")
        );
        assert_eq!(out[0]["params"]["request"]["method"], json!("POST"));
        assert_eq!(out[0]["params"]["request"]["postData"], json!("body"));
        assert_eq!(
            out[0]["params"]["request"]["postDataEntries"],
            json!([{ "bytes": "Ym9keQ==" }])
        );
        assert_eq!(out[0]["params"]["request"]["initialPriority"], "High");
        assert_eq!(
            out[0]["params"]["request"]["referrerPolicy"],
            "strict-origin-when-cross-origin"
        );
        assert_eq!(out[0]["params"]["type"], json!("Fetch"));
        assert!(matches!(
            sidecar.as_ref(),
            Some(AutomationEvent::NetworkBeforeRequestSent(event))
                if event.request_id.as_str() == "REQ-42"
                    && event.method.as_deref() == Some("POST")
                    && event.request_body.as_ref().is_some_and(|body| body.text() == "body")
                    && event.resource_type == Some(DevToolsNetworkResourceType::Fetch)
                    && event.fetch_request_id.is_none()
        ));
    }

    #[test]
    fn response_received_serializes_from_automation_event_shape() {
        let mut events = Vec::new();

        emit_response_received(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            43.0,
            &Url::parse("https://example.test/api").unwrap(),
            201,
            None,
            &[
                ("content-type".to_owned(), b"application/json".to_vec()),
                ("x-test".to_owned(), b"1".to_vec()),
            ],
            &[],
            128,
            false,
            &moli_fetch::NegotiatedHttpVersion::Http2.into(),
            false,
            DevToolsNetworkResourceType::Fetch,
            &[],
            None,
        );
        let out = protocol_messages_from_background_events(events);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["sessionId"], json!("SID-1"));
        assert_eq!(out[0]["method"], json!("Network.responseReceived"));
        assert_eq!(out[0]["params"]["requestId"], json!("REQ-42"));
        assert_eq!(out[0]["params"]["loaderId"], json!("LOADER-1"));
        assert_eq!(out[0]["params"]["frameId"], json!("FRAME-1"));
        assert_eq!(out[0]["params"]["timestamp"], json!(43.0));
        assert_eq!(out[0]["params"]["type"], json!("Fetch"));
        assert_eq!(out[0]["params"]["hasExtraInfo"], json!(false));
        assert_eq!(
            out[0]["params"]["response"]["url"],
            json!("https://example.test/api")
        );
        assert_eq!(out[0]["params"]["response"]["status"], json!(201));
        assert_eq!(out[0]["params"]["response"]["statusText"], json!("Created"));
        assert_eq!(
            out[0]["params"]["response"]["headers"]["content-type"],
            json!("application/json")
        );
        assert_eq!(
            out[0]["params"]["response"]["encodedDataLength"],
            json!(128)
        );
        assert_eq!(out[0]["params"]["response"]["fromDiskCache"], json!(false));
        assert_eq!(out[0]["params"]["response"]["protocol"], json!("h2"));
    }

    #[test]
    fn cached_response_emits_served_from_cache_before_response() {
        let mut events = Vec::new();

        emit_response_received(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            43.0,
            &Url::parse("https://example.test/cached.js").unwrap(),
            200,
            None,
            &[],
            &[],
            29,
            true,
            &Default::default(),
            false,
            DevToolsNetworkResourceType::Script,
            &[],
            None,
        );

        assert_eq!(events.len(), 2);
        let (cached, cached_sidecar) = events.remove(0).into_parts();
        assert_eq!(
            cached,
            json!({
                "method": "Network.requestServedFromCache",
                "params": { "requestId": "REQ-42" },
                "sessionId": "SID-1"
            })
        );
        assert!(cached_sidecar.is_none());

        let (response, response_sidecar) = events.remove(0).into_parts();
        assert_eq!(response["method"], json!("Network.responseReceived"));
        assert_eq!(response["params"]["response"]["fromDiskCache"], json!(true));
        let cached = &response["params"]["response"];
        assert_eq!(cached["connectionId"], 0);
        for field in ["remoteIPAddress", "remotePort", "securityDetails", "timing"] {
            assert!(cached.get(field).is_none());
        }
        assert!(matches!(
            response_sidecar,
            Some(AutomationEvent::NetworkResponseStarted(event))
                if event.request_id.as_str() == "REQ-42" && event.from_cache
        ));
    }

    #[test]
    fn cached_redirect_emits_served_from_cache_before_next_request() {
        let mut events = Vec::new();
        let document_url = Url::parse("https://example.test/page").unwrap();
        let redirect_url = Url::parse("https://example.test/start").unwrap();
        let final_url = Url::parse("https://example.test/final").unwrap();

        emit_request_will_be_sent(
            &mut events,
            Some("SID-1"),
            None,
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            43.0,
            &document_url,
            &final_url,
            "GET",
            None,
            &[],
            DevToolsNetworkResourceType::Fetch,
            Some(moli_fetch::RequestLoadMetadata::new(
                moli_fetch::ResourceLoadPriority::Low,
                "no-referrer",
            )),
            SubresourceRequestInitiatorType::Script,
            Some((
                &redirect_url,
                302,
                &[("Content-Type".into(), b"text/plain; charset=utf-8".to_vec())],
                true,
                &moli_fetch::NegotiatedHttpVersion::Http2.into(),
            )),
            false,
            None,
            true,
            &[],
        );

        assert_eq!(events.len(), 2);
        let (cached, cached_sidecar) = events.remove(0).into_parts();
        assert_eq!(
            cached,
            json!({
                "method": "Network.requestServedFromCache",
                "params": { "requestId": "REQ-42" },
                "sessionId": "SID-1"
            })
        );
        assert!(cached_sidecar.is_none());

        let (request, request_sidecar) = events.remove(0).into_parts();
        assert_eq!(request["method"], json!("Network.requestWillBeSent"));
        assert_eq!(request["params"]["request"]["initialPriority"], "Low");
        assert_eq!(
            request["params"]["request"]["referrerPolicy"],
            "no-referrer"
        );
        assert_eq!(
            request["params"]["redirectResponse"]["fromDiskCache"],
            json!(true)
        );
        assert_eq!(
            request["params"]["redirectResponse"]["protocol"],
            json!("h2")
        );
        assert_eq!(request["params"]["redirectResponse"]["charset"], "utf-8");
        assert!(matches!(
            request_sidecar,
            Some(AutomationEvent::NetworkBeforeRequestSent(event))
                if event.request_id.as_str() == "REQ-42"
        ));
    }

    #[test]
    fn response_received_preserves_custom_status_text() {
        let mut events = Vec::new();

        emit_response_received(
            &mut events,
            None,
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            43.0,
            &Url::parse("https://example.test/service-worker-response").unwrap(),
            200,
            Some("OK from serviceworker"),
            &[],
            &[],
            0,
            false,
            &Default::default(),
            false,
            DevToolsNetworkResourceType::Fetch,
            &[],
            None,
        );
        let out = protocol_messages_from_background_events(events);

        assert_eq!(
            out[0]["params"]["response"]["statusText"],
            json!("OK from serviceworker")
        );
    }

    #[test]
    fn blocked_response_received_serializes_fetch_request_marker() {
        let mut events = Vec::new();

        emit_response_received(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            43.0,
            &Url::parse("https://example.test/api").unwrap(),
            200,
            None,
            &[],
            &[],
            0,
            false,
            &Default::default(),
            false,
            DevToolsNetworkResourceType::Fetch,
            &[DevToolsNetworkInterceptId::from("intercept-response")],
            Some("FETCH-42"),
        );
        assert_eq!(events.len(), 1);
        let event = events.pop().expect("response event should be emitted");
        let internal_message = event
            .protocol_message()
            .expect("network event should carry protocol payload");

        assert_eq!(
            internal_message["method"],
            json!("Network.responseReceived")
        );
        assert_eq!(internal_message["params"]["requestId"], json!("REQ-42"));
        assert_eq!(
            internal_message["params"]["__moliBlockedInterceptors"],
            json!(["intercept-response"])
        );
        assert_eq!(
            internal_message["params"]["__moliFetchRequestId"],
            json!("FETCH-42")
        );
        assert!(matches!(
            event.clone().into_parts().1,
            Some(AutomationEvent::NetworkResponseStarted(network_event))
                if network_event.blocked_intercepts
                    == vec![DevToolsNetworkInterceptId::from("intercept-response")]
        ));

        let wire_message = event.into_protocol_message();
        assert_eq!(wire_message["method"], json!("Network.responseReceived"));
        assert_eq!(wire_message["params"]["requestId"], json!("REQ-42"));
        assert!(wire_message["params"]["__moliBlockedInterceptors"].is_null());
        assert!(wire_message["params"]["__moliFetchRequestId"].is_null());
    }

    #[test]
    fn body_finished_serializes_data_before_loading_finished() {
        let mut events = Vec::new();

        emit_body_finished(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            44.0,
            super::BodyLengths::new(256, false),
            DevToolsNetworkResourceType::Xhr,
        );
        assert!(events[0].clone().into_parts().1.is_none());
        assert!(matches!(
            events[1].clone().into_parts().1,
            Some(AutomationEvent::NetworkResponseCompleted(network_event))
                if network_event.request_id == DevToolsRequestId::from("REQ-42")
                    && network_event.encoded_data_length == Some(256)
                    && network_event.resource_type == Some(DevToolsNetworkResourceType::Xhr)
        ));
        let out = protocol_messages_from_background_events(events);

        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["sessionId"], json!("SID-1"));
        assert_eq!(out[0]["method"], json!("Network.dataReceived"));
        assert_eq!(
            out[0]["params"],
            json!({
                "requestId": "REQ-42",
                "timestamp": 44.0,
                "dataLength": 256,
                "encodedDataLength": 256,
            })
        );
        assert_eq!(out[1]["sessionId"], json!("SID-1"));
        assert_eq!(out[1]["method"], json!("Network.loadingFinished"));
        assert_eq!(
            out[1]["params"],
            json!({
                "requestId": "REQ-42",
                "timestamp": 44.0,
                "encodedDataLength": 256,
            })
        );
    }

    #[test]
    fn empty_body_finishes_without_fabricating_data_chunk() {
        let mut events = Vec::new();

        emit_body_finished(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            44.0,
            super::BodyLengths::new(0, false),
            DevToolsNetworkResourceType::Xhr,
        );
        let out = protocol_messages_from_background_events(events);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], json!("Network.loadingFinished"));
        assert_eq!(out[0]["params"]["encodedDataLength"], json!(0));
    }

    #[test]
    fn loading_failed_serializes_from_automation_event_shape() {
        let mut events = Vec::new();

        emit_loading_failed(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            45.0,
            "net::ERR_FAILED",
            DevToolsNetworkResourceType::Fetch,
        );
        assert!(matches!(
            events[0].clone().into_parts().1,
            Some(AutomationEvent::NetworkFetchError(network_event))
                if network_event.request_id == DevToolsRequestId::from("REQ-42")
                    && network_event.error_text.as_deref() == Some("net::ERR_FAILED")
        ));
        let out = protocol_messages_from_background_events(events);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["sessionId"], json!("SID-1"));
        assert_eq!(out[0]["method"], json!("Network.loadingFailed"));
        assert_eq!(
            out[0]["params"],
            json!({
                "requestId": "REQ-42",
                "timestamp": 45.0,
                "type": "Fetch",
                "errorText": "net::ERR_FAILED",
                "canceled": false,
            })
        );
    }

    #[test]
    fn aborted_loading_failed_serializes_canceled() {
        let mut events = Vec::new();

        emit_loading_failed(
            &mut events,
            Some("SID-1"),
            "REQ-42",
            "FRAME-1",
            "LOADER-1",
            45.0,
            NET_ERR_ABORTED_ERROR_TEXT,
            DevToolsNetworkResourceType::Fetch,
        );
        let out = protocol_messages_from_background_events(events);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], json!("Network.loadingFailed"));
        assert_eq!(out[0]["params"]["errorText"], json!("net::ERR_ABORTED"));
        assert_eq!(out[0]["params"]["canceled"], json!(true));
    }

    #[test]
    fn aborted_loading_failed_fallback_serializes_canceled() {
        let mut events = Vec::new();

        emit_cdp_network_automation_event(
            &mut events,
            AutomationEvent::NetworkFetchError(NetworkRequestEvent {
                load_metadata: None,
                target_id: DevToolsTargetId::from("FRAME-1"),
                frame_id: Some(DevToolsFrameId::from("FRAME-1")),
                request_id: DevToolsRequestId::from("REQ-42"),
                loader_id: Some(DevToolsLoaderId::from("LOADER-1")),
                url: String::new(),
                document_url: None,
                method: None,
                request_headers: Vec::new(),
                request_body: None,
                request_initiator_type: None,
                bidi_request_initiator_type: None,
                redirect_response: None,
                redirect_has_extra_info: false,
                request_cookie_report: None,
                resource_type: Some(DevToolsNetworkResourceType::Fetch),
                timestamp: Some(45.0),
                wall_time: None,
                status: None,
                status_text: None,
                response_headers: Vec::new(),
                response_mime_type: None,
                response_connection: None,
                response_protocol: None,
                encoded_data_length: None,
                from_cache: false,
                has_extra_info: false,
                error_text: Some(NET_ERR_ABORTED_ERROR_TEXT.to_owned()),
                loading_failed_canceled: true,
                blocked_intercepts: Vec::new(),
                fetch_request_id: None,
                network_id: None,

                auth_challenge: None,
            }),
            Some("SID-1"),
        );
        let out = protocol_messages_from_background_events(events);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], json!("Network.loadingFailed"));
        assert_eq!(out[0]["params"]["errorText"], json!("net::ERR_ABORTED"));
        assert_eq!(out[0]["params"]["canceled"], json!(true));
    }
}
