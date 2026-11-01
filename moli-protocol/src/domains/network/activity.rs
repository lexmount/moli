use crate::conn::{CdpConnection, CommandOwnerScope};
use crate::domains::activity::{
    PreparedSubresourceContinueAction, ProtocolOutputPayloads, ProtocolOutputProjectionContext,
    ProtocolOutputSink, ProtocolOutputSlot,
    prepare_subresource_continue_action_for_renderer_record,
};
use crate::domains::fetch;

use super::TargetSubresourceFetchPauseOutput;
use super::output_queue::{
    PendingNetworkBacklogDeliverySnapshot, TargetNetworkBacklogPreparedDelivery,
};
use super::{
    NetworkBacklogProjectionContext, emit_pending_network_backlog_activity_background_events,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NetworkActivityOutput {
    PendingSubresourceContinueEvents,
    RendererNetworkLive,
    NetworkBacklog,
    SubresourceFetchInterception,
}

#[derive(Debug, Default)]
pub(crate) struct NetworkPreparedOutputs {
    pending_subresource_continue_actions: Vec<PreparedSubresourceContinueAction>,
    automatic_subresource_continuations: Vec<fetch::PreparedSubresourceAutoContinue>,
    renderer_live: Vec<PendingNetworkBacklogDeliverySnapshot>,
    backlog: TargetNetworkBacklogPreparedDelivery,
    subresource_fetch_pauses: Vec<TargetSubresourceFetchPauseOutput>,
}

#[derive(Debug, Default)]
pub(crate) struct NetworkPreparedOutputSlot {
    outputs: NetworkPreparedOutputs,
}

pub(in crate::domains) fn project_subresource_continuations(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    payloads: &mut ProtocolOutputPayloads,
) {
    if let Some(network) = payloads.network_mut() {
        let owner = context.owner().clone();
        network.outputs.publish_subresource_continuations(
            conn,
            &owner,
            context.command.protocol_events_mut(),
            context.renderer_source,
        );
    }
}

impl NetworkPreparedOutputs {
    pub(crate) fn from_worker_continue(
        action: crate::domains::activity::PreparedSubresourceContinueAction,
    ) -> Self {
        Self {
            pending_subresource_continue_actions: vec![action],
            ..Default::default()
        }
    }
    pub(crate) fn project_worker(
        mut self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> Vec<crate::conn::BackgroundProtocolEvent> {
        let mut events = Vec::new();
        super::backlog::emit_prepared_renderer_network_live_background_events(
            conn,
            &mut events,
            owner,
            &mut self.renderer_live,
        );
        let sessions = conn.network_event_session_ids_for_owner(owner);
        fetch::emit_subresource_fetch_pause_outputs(
            conn,
            &mut events,
            owner,
            &sessions,
            std::mem::take(&mut self.subresource_fetch_pauses),
        );
        self.publish_subresource_continuations(conn, owner, &mut events, source);
        events
    }

    fn publish_subresource_continuations(
        &mut self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        out: &mut Vec<crate::conn::BackgroundProtocolEvent>,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        for continuation in std::mem::take(&mut self.automatic_subresource_continuations) {
            continuation.publish(conn);
        }
        for action in std::mem::take(&mut self.pending_subresource_continue_actions) {
            if let Some(continuation) =
                crate::domains::activity::prepare_subresource_continue_action(
                    conn, out, owner, action,
                )
            {
                continuation.publish(conn, source);
            }
        }
    }

    pub(crate) fn from_renderer_live_delivery(
        renderer_live: PendingNetworkBacklogDeliverySnapshot,
    ) -> Self {
        Self {
            automatic_subresource_continuations: Vec::new(),
            pending_subresource_continue_actions: Vec::new(),
            renderer_live: if renderer_live.delivery_entries().next().is_some() {
                vec![renderer_live]
            } else {
                Vec::new()
            },
            backlog: TargetNetworkBacklogPreparedDelivery::default(),
            subresource_fetch_pauses: Vec::new(),
        }
    }

    pub(crate) fn backlog_projection_context<'a>(
        owner: &CommandOwnerScope,
        frame_id: Option<&'a str>,
        base_timestamp: Option<f64>,
        contextual_subresource_request_id: Option<&'a str>,
        prepared_outputs: Option<&'a mut Self>,
    ) -> NetworkBacklogProjectionContext<'a> {
        NetworkBacklogProjectionContext::for_owner(owner)
            .with_frame_id(frame_id)
            .with_base_timestamp(base_timestamp)
            .with_contextual_subresource_request_id(contextual_subresource_request_id)
            .with_prepared_outputs(prepared_outputs)
    }

    pub(crate) fn from_subresource_fetch_pauses(
        subresource_fetch_pauses: Vec<TargetSubresourceFetchPauseOutput>,
    ) -> Self {
        Self {
            automatic_subresource_continuations: Vec::new(),
            pending_subresource_continue_actions: Vec::new(),
            renderer_live: Vec::new(),
            backlog: TargetNetworkBacklogPreparedDelivery::default(),
            subresource_fetch_pauses,
        }
    }

    pub(crate) fn from_subresource_fetch_pauses_and_continuations(
        pauses: Vec<TargetSubresourceFetchPauseOutput>,
        automatic_subresource_continuations: Vec<fetch::PreparedSubresourceAutoContinue>,
    ) -> Self {
        Self {
            automatic_subresource_continuations,
            ..Self::from_subresource_fetch_pauses(pauses)
        }
    }

    pub(crate) fn from_renderer_subresource_continue(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        source_document: moli_core::RendererDocumentLifecycleIdentity,
        event: moli_core::page::PendingSubresourceContinueEvent,
        network_pause: Option<moli_core::network::ResourceInterceptionPause>,
        response_body: Option<moli_core::network::ResourceInterceptionBody>,
    ) -> Self {
        Self {
            automatic_subresource_continuations: Vec::new(),
            pending_subresource_continue_actions:
                prepare_subresource_continue_action_for_renderer_record(
                    conn,
                    owner,
                    source_document,
                    event,
                    network_pause,
                    response_body,
                )
                .into_iter()
                .collect(),
            renderer_live: Vec::new(),
            backlog: TargetNetworkBacklogPreparedDelivery::default(),
            subresource_fetch_pauses: Vec::new(),
        }
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.automatic_subresource_continuations
            .extend(other.automatic_subresource_continuations);
        self.pending_subresource_continue_actions
            .extend(other.pending_subresource_continue_actions);
        self.renderer_live.extend(other.renderer_live);
        self.backlog.extend(other.backlog);
        self.subresource_fetch_pauses
            .extend(other.subresource_fetch_pauses);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.automatic_subresource_continuations.is_empty()
            && self.pending_subresource_continue_actions.is_empty()
            && self.renderer_live.is_empty()
            && !self.backlog.has_delivery_output()
            && self.subresource_fetch_pauses.is_empty()
    }

    pub(crate) fn outputs(&self) -> Vec<NetworkActivityOutput> {
        let mut outputs = Vec::new();
        if !self.pending_subresource_continue_actions.is_empty()
            || !self.automatic_subresource_continuations.is_empty()
        {
            outputs.push(NetworkActivityOutput::PendingSubresourceContinueEvents);
        }
        if !self.renderer_live.is_empty() {
            outputs.push(NetworkActivityOutput::RendererNetworkLive);
        }
        if self.backlog.has_delivery_output() {
            outputs.push(NetworkActivityOutput::NetworkBacklog);
        }
        if !self.subresource_fetch_pauses.is_empty() {
            outputs.push(NetworkActivityOutput::SubresourceFetchInterception);
        }
        outputs
    }

    pub(in crate::domains) fn append_to_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if !self.is_empty() {
            for output in self.outputs() {
                match output {
                    NetworkActivityOutput::PendingSubresourceContinueEvents => {
                        sink.push_produced_slot(SLOT_PENDING_SUBRESOURCE_CONTINUE);
                    }
                    NetworkActivityOutput::RendererNetworkLive => {
                        sink.push_produced_slot(SLOT_RENDERER_NETWORK_LIVE);
                    }
                    NetworkActivityOutput::NetworkBacklog => {
                        sink.push_produced_slot(SLOT_NETWORK_BACKLOG);
                    }
                    NetworkActivityOutput::SubresourceFetchInterception => {
                        sink.push_produced_slot(SLOT_SUBRESOURCE_FETCH_INTERCEPTION);
                    }
                }
            }
            sink.push_prepared_payload(NetworkPreparedOutputSlot::from_outputs(self).into());
        }
    }

    pub(crate) fn take_subresource_fetch_pauses(
        &mut self,
    ) -> Option<Vec<TargetSubresourceFetchPauseOutput>> {
        (!self.subresource_fetch_pauses.is_empty())
            .then(|| std::mem::take(&mut self.subresource_fetch_pauses))
    }

    #[cfg(test)]
    pub(crate) fn from_prepared_subresource_continue_actions_for_test(
        actions: Vec<PreparedSubresourceContinueAction>,
    ) -> Self {
        Self {
            automatic_subresource_continuations: Vec::new(),
            pending_subresource_continue_actions: actions,
            renderer_live: Vec::new(),
            backlog: TargetNetworkBacklogPreparedDelivery::default(),
            subresource_fetch_pauses: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_subresource_fetch_interception_for_test(
        page_owner: crate::conn::TargetPageResidenceIdentity,
    ) -> Self {
        use crate::conn::{PendingSubresourceFetchOwnerKind, PendingSubresourceFetchRequest};
        use moli_core::page::{PendingSubresourceFetchInfo, SubresourceResourceType};
        use serde_json::json;
        use url::Url;

        let info = PendingSubresourceFetchInfo {
            load_metadata: None,
            internal_id: 7,
            network_request_handle: None,
            frame_id: Some("FRAME-1".to_owned()),
            document_url: Url::parse("https://example.test/page").unwrap(),
            url: Url::parse("https://example.test/api").unwrap(),
            websocket_socket_id: None,
            method: "GET".to_owned(),
            request_headers: Vec::new().into(),
            request_body: None,
            request_body_bytes: None,
            resource_type: SubresourceResourceType::Fetch,
            request_cookie_report: None,
        };
        let pending = PendingSubresourceFetchRequest {
            residence: crate::conn::PendingSubresourceFetchResidence::Page(page_owner),
            owner_session_id: None,
            action_session_id: None,
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            internal_id: info.internal_id,
            network_request_id: "REQ-1".to_owned(),
            network_request_handle: None,
            frame_id: "FRAME-1".to_owned(),
            document_url: info.document_url.clone(),
            resource_type: info.resource_type,
            websocket_socket_id: None,
            is_http_redirect: false,
            request_stage_intercepts: Vec::new(),
            response_stage_decisions: Vec::new(),
            request_stage_chain: None,
        };
        let network_output =
            super::TargetSubresourceFetchPauseNetworkOutput::from_pending_fetch_info(
                "REQ-1".to_owned(),
                "FRAME-1".to_owned(),
                "LOADER-1".to_owned(),
                12.0,
                info.document_url.clone(),
                &info,
            );
        let payload = json!({
            "requestId": "FETCH-1",
            "frameId": "FRAME-1",
            "request": {
                "url": "https://example.test/api",
                "method": "GET",
                "headers": {},
                "hasPostData": false,
            },
            "resourceType": "Fetch",
            "networkId": "REQ-1",
        });
        Self::from_subresource_fetch_pauses(vec![TargetSubresourceFetchPauseOutput::new(
            network_output,
            Some("FETCH-SID".to_owned()),
            "FETCH-1".to_owned(),
            pending,
            payload,
        )])
    }

    pub(in crate::domains::network) fn backlog_mut(
        &mut self,
    ) -> &mut TargetNetworkBacklogPreparedDelivery {
        &mut self.backlog
    }

    pub(in crate::domains::network) fn renderer_live_mut(
        &mut self,
    ) -> &mut Vec<PendingNetworkBacklogDeliverySnapshot> {
        &mut self.renderer_live
    }
}

impl NetworkPreparedOutputSlot {
    pub(crate) fn from_outputs(outputs: NetworkPreparedOutputs) -> Self {
        Self { outputs }
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.outputs.extend(other.outputs);
    }

    pub(crate) fn take_subresource_fetch_pauses(
        &mut self,
    ) -> Option<Vec<TargetSubresourceFetchPauseOutput>> {
        self.outputs.take_subresource_fetch_pauses()
    }

    pub(crate) fn backlog_projection_context<'a>(
        &'a mut self,
        owner: &CommandOwnerScope,
        frame_id: Option<&'a str>,
        base_timestamp: Option<f64>,
        contextual_subresource_request_id: Option<&'a str>,
    ) -> NetworkBacklogProjectionContext<'a> {
        NetworkPreparedOutputs::backlog_projection_context(
            owner,
            frame_id,
            base_timestamp,
            contextual_subresource_request_id,
            Some(&mut self.outputs),
        )
    }

    pub(crate) fn emit_backlog_activity_background_events(
        &mut self,
        conn: &mut CdpConnection,
        out: &mut Vec<crate::conn::BackgroundProtocolEvent>,
        owner: &CommandOwnerScope,
        frame_id: Option<&str>,
        base_timestamp: Option<f64>,
        contextual_subresource_request_id: Option<&str>,
    ) {
        emit_pending_network_backlog_activity_background_events(
            conn,
            out,
            self.backlog_projection_context(
                owner,
                frame_id,
                base_timestamp,
                contextual_subresource_request_id,
            ),
        );
    }

    pub(crate) fn emit_renderer_live_background_events(
        &mut self,
        conn: &mut CdpConnection,
        out: &mut Vec<crate::conn::BackgroundProtocolEvent>,
        owner: &CommandOwnerScope,
    ) {
        super::emit_prepared_renderer_network_live_background_events(
            conn,
            out,
            owner,
            self.outputs.renderer_live_mut(),
        );
    }
}

pub(in crate::domains) const SLOT_PENDING_SUBRESOURCE_CONTINUE: ProtocolOutputSlot =
    ProtocolOutputSlot::PendingSubresourceContinueEvents;
pub(in crate::domains) const SLOT_RENDERER_NETWORK_LIVE: ProtocolOutputSlot =
    ProtocolOutputSlot::RendererNetworkLive;
pub(in crate::domains) const SLOT_NETWORK_BACKLOG: ProtocolOutputSlot =
    ProtocolOutputSlot::NetworkBacklog;
pub(in crate::domains) const SLOT_SUBRESOURCE_FETCH_INTERCEPTION: ProtocolOutputSlot =
    ProtocolOutputSlot::SubresourceFetchInterception;

pub(in crate::domains) fn project_network_backlog(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    prepared_outputs: &mut ProtocolOutputPayloads,
) {
    let owner = context.owner().clone();
    if let Some(slot) = prepared_outputs.network_mut() {
        slot.emit_backlog_activity_background_events(
            conn,
            context.command.protocol_events_mut(),
            &owner,
            context.subresource_frame_id,
            context.subresource_timestamp,
            context.subresource_network_request_id,
        );
    }
}

pub(in crate::domains) fn project_renderer_network_live(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    prepared_outputs: &mut ProtocolOutputPayloads,
) {
    let owner = context.owner().clone();
    if let Some(slot) = prepared_outputs.network_mut() {
        slot.emit_renderer_live_background_events(
            conn,
            context.command.protocol_events_mut(),
            &owner,
        );
    }
}

pub(in crate::domains) fn project_subresource_fetch_interception(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    prepared_outputs: &mut ProtocolOutputPayloads,
) {
    let owner = context.owner().clone();
    if let Some(pauses) = prepared_outputs
        .network_mut()
        .and_then(NetworkPreparedOutputSlot::take_subresource_fetch_pauses)
    {
        let mut events = Vec::new();
        let network_session_ids = conn.network_event_session_ids_for_owner(&owner);
        fetch::emit_subresource_fetch_pause_outputs(
            conn,
            &mut events,
            &owner,
            &network_session_ids,
            pauses,
        );
        context.command.protocol_events_mut().extend(events);
    }
}

pub(in crate::domains) fn network_backlog_prepared_outputs_for_owner(
    conn: &mut CdpConnection,
    owner: &crate::conn::CommandOwnerScope,
    preferred_request_id: Option<super::NetworkBacklogPreferredRequestId<'_>>,
) -> NetworkPreparedOutputs {
    let mut outputs = NetworkPreparedOutputs::default();
    let session_id = owner.session_id();
    let primary_session_id = conn.runtime_session_owner_primary_session_id_for_owner(owner);
    if let Some(backlog) = conn.network_backlog_prepared_delivery_for_owner(
        owner,
        session_id,
        primary_session_id.as_deref(),
        preferred_request_id,
    ) {
        outputs.extend(NetworkPreparedOutputs {
            automatic_subresource_continuations: Vec::new(),
            pending_subresource_continue_actions: Vec::new(),
            renderer_live: Vec::new(),
            backlog,
            subresource_fetch_pauses: Vec::new(),
        });
    }
    outputs
}

#[cfg(test)]
mod tests {
    use crate::conn::{
        CommandDispatchContext, CommandOwnerScope, PendingSubresourceFetchOwnerKind,
    };
    use axum::{
        Router,
        extract::ws::{Message, WebSocketUpgrade},
        response::IntoResponse,
        routing::get,
    };
    use moli_core::page::{
        PendingSubresourceContinueEvent, PendingSubresourceResponseInfo,
        SubresourceNetworkRequestHandle, SubresourceResourceType, SubresourceResponseBody,
    };
    use serde_json::json;
    use tokio::net::TcpListener;
    use url::Url;

    use super::NetworkPreparedOutputs;
    use crate::{
        conn::{BrowserContext, CdpConnection, PageTargetHost, PendingSubresourceFetchRequest},
        domains::activity::{ProtocolOutputPayloads, ProtocolOutputProjectionContext},
        testing::{TestContext, wait_until_message, wait_until_messages},
    };

    fn pending_request_for_page(
        page_owner: crate::conn::TargetPageResidenceIdentity,
        internal_id: u64,
        network_request_id: &str,
        request_handle: SubresourceNetworkRequestHandle,
    ) -> PendingSubresourceFetchRequest {
        PendingSubresourceFetchRequest {
            residence: crate::conn::PendingSubresourceFetchResidence::Page(page_owner),
            owner_session_id: None,
            action_session_id: None,
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            internal_id,
            network_request_id: network_request_id.to_owned(),
            network_request_handle: Some(request_handle),
            frame_id: "FRAME-1".to_owned(),
            document_url: Url::parse("https://example.test/page").unwrap(),
            resource_type: SubresourceResourceType::Fetch,
            websocket_socket_id: None,
            is_http_redirect: false,
            request_stage_intercepts: Vec::new(),
            response_stage_decisions: Vec::new(),
            request_stage_chain: None,
        }
    }

    async fn websocket_echo_handler(ws: WebSocketUpgrade) -> impl IntoResponse {
        ws.on_upgrade(|mut socket| async move {
            while let Some(Ok(message)) = socket.recv().await {
                match message {
                    Message::Text(text) => {
                        let _ = socket.send(Message::Text(text)).await;
                    }
                    Message::Binary(bytes) => {
                        let _ = socket.send(Message::Binary(bytes)).await;
                    }
                    Message::Close(_frame) => {
                        // recv already queued the Close reply; flush before releasing TCP.
                        let _ = futures_util::SinkExt::flush(&mut socket).await;
                        break;
                    }
                    Message::Ping(bytes) => {
                        let _ = socket.send(Message::Pong(bytes)).await;
                    }
                    Message::Pong(_) => {}
                }
            }
        })
    }

    #[test]
    fn network_prepared_outputs_build_backlog_projection_context() {
        let mut prepared = NetworkPreparedOutputs::default();
        let owner = CommandOwnerScope::for_session("SID-1");
        let context = NetworkPreparedOutputs::backlog_projection_context(
            &owner,
            Some("FRAME-1"),
            Some(11.0),
            Some("REQ-1"),
            Some(&mut prepared),
        );

        assert_eq!(context.session_id(), Some("SID-1"));
        assert_eq!(context.frame_id, Some("FRAME-1"));
        assert_eq!(context.base_timestamp, Some(11.0));
        assert!(
            context.prepared_outputs.is_some(),
            "Network captured outputs should own Network backlog projection-context construction"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pending_subresource_continue_drain_consumes_prepared_events_without_page_readback() {
        let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-1");
        bc.attach_active_session("SID-1");
        bc.active_page_target_mut().fetch_owner.configure(
            Some("SID-1".to_owned()),
            false,
            vec![crate::conn::FetchInterceptionPattern {
                url_pattern: "https://example.test/api".to_owned(),
                resource_type_filter: None,
                request_stage: crate::conn::FetchRequestStage::Response,
            }],
        );
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
        let page_owner = ctx.with_fixture(|conn| {
            conn.target_page_residence_identity_for_session(Some("SID-1"))
                .expect("test target should expose a Page residence identity")
        });
        let pending = PendingSubresourceFetchRequest {
            residence: crate::conn::PendingSubresourceFetchResidence::Page(page_owner),
            owner_session_id: None,
            action_session_id: None,
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            internal_id: 7,
            network_request_id: "network-req-1".to_owned(),
            network_request_handle: None,
            frame_id: "FRAME-1".to_owned(),
            document_url: Url::parse("https://example.test/page").unwrap(),
            resource_type: SubresourceResourceType::Fetch,
            websocket_socket_id: None,
            is_http_redirect: false,
            request_stage_intercepts: Vec::new(),
            response_stage_decisions: Vec::new(),
            request_stage_chain: None,
        };
        ctx.with_fixture(|conn| {
            assert!(
                conn.register_in_flight_subresource_fetch_request_for_owner(
                    &crate::conn::CommandOwnerScope::for_session("SID-1"),
                    Some("fetch-req-1".to_owned()),
                    pending,
                ),
                "test setup should register owner-local in-flight subresource fetch"
            )
        });
        let event =
            PendingSubresourceContinueEvent::ResponsePaused(PendingSubresourceResponseInfo {
                request: moli_page_types::SubresourceRequestData {
                    url: Url::parse("https://example.test/api").unwrap(),
                    method: "GET".to_owned(),
                    headers: Vec::new().into(),
                    body: None,
                    body_bytes: None,
                    load_metadata: None,
                    cookie_report: None,
                },
                internal_id: 7,
                final_url: Url::parse("https://example.test/api").unwrap(),
                resource_type: SubresourceResourceType::Fetch,
                request_include_credentials: false,
                network_request_headers: None,
                response_status: 200,
                response_headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                response_body: SubresourceResponseBody::from_bytes(b"prepared".to_vec()),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
            });
        let action = ctx
            .with_fixture(|conn| {
                crate::domains::activity::PreparedSubresourceContinueAction::capture_for_test(
                    conn,
                    Some("SID-1"),
                    event,
                )
            })
            .expect("test target should capture the prepared continue action");
        let prepared =
            ProtocolOutputPayloads::from_slot(super::NetworkPreparedOutputSlot::from_outputs(
                NetworkPreparedOutputs::from_prepared_subresource_continue_actions_for_test(vec![
                    action,
                ]),
            ));
        let owner = CommandOwnerScope::for_session("SID-1");
        let mut command_context = CommandDispatchContext::default();
        let projection = crate::domains::activity::PreparedProtocolOutputs::from_slots_for_test(
            [crate::domains::activity::ProtocolOutputSlot::PendingSubresourceContinueEvents],
            prepared,
        );
        ctx.project_fixture_outputs(projection, owner, &mut command_context)
            .await
            .unwrap();

        ctx.with_fixture(|conn| {
            assert!(
                conn.runtime_session_owner_slot(Some("SID-1"))
                    .expect("runtime owner slot should exist")
                    .loaded_page()
                    .is_none(),
                "prepared pending subresource continue emission must not require a loaded page"
            )
        });
        let out = command_context
            .take_protocol_events()
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], json!("Fetch.requestPaused"));
        assert_eq!(out[0]["sessionId"], json!("SID-1"));
        assert_eq!(out[0]["params"]["requestId"], json!("fetch-req-1"));
        assert_eq!(out[0]["params"]["networkId"], json!("network-req-1"));
        assert_eq!(out[0]["params"]["frameId"], json!("FRAME-1"));
        assert_eq!(out[0]["params"]["responseStatusCode"], json!(200));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn renderer_continuation_ack_does_not_hold_later_projection_output() {
        use futures_util::FutureExt as _;
        use std::time::Duration;

        let mut ctx = TestContext::new();
        let mut browser = BrowserContext::new("BID-continue".to_owned());
        browser.set_active_target_id("TID-continue");
        browser.attach_active_session("SID-continue");
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser));
        ctx.install_navigation_fixture_for_session_owner(
            "data:text/html,ready",
            Some("SID-continue"),
        )
        .await;
        let (owner, action) = ctx.with_fixture(|conn| {
            let owner = CommandOwnerScope::for_session("SID-continue");
            let page = conn
                .target_page_residence_identity_for_owner(&owner)
                .unwrap();
            let document = conn
                .target_root_document_lifecycle_identity_for_owner(&owner)
                .unwrap();
            let renderer = conn
                .renderer_page_residence_identity_for_owner(&owner)
                .unwrap();
            let command = conn
                .capture_document_output_command_target(&owner, &page, renderer, document)
                .unwrap();
            let mut request = pending_request_for_page(
                page.clone(),
                4200,
                "network-continuation",
                SubresourceNetworkRequestHandle::new(4200),
            );
            request.residence = crate::conn::PendingSubresourceFetchResidence::Document {
                page_owner: page,
                command_target: command,
            };
            assert!(
                conn.register_in_flight_subresource_fetch_request_for_owner(&owner, None, request)
            );
            let url = Url::parse("https://example.test/resource").unwrap();
            let outputs = NetworkPreparedOutputs::from_renderer_subresource_continue(
                conn,
                &owner,
                document,
                PendingSubresourceContinueEvent::ResponsePaused(PendingSubresourceResponseInfo {
                    request: moli_page_types::SubresourceRequestData {
                        url: url.clone(),
                        method: "GET".to_owned(),
                        headers: Vec::new().into(),
                        body: None,
                        body_bytes: None,
                        load_metadata: None,
                        cookie_report: None,
                    },
                    internal_id: 4200,
                    final_url: url,
                    resource_type: SubresourceResourceType::Fetch,
                    request_include_credentials: false,
                    network_request_headers: None,
                    response_status: 200,
                    response_headers: Vec::new(),
                    response_body: SubresourceResponseBody::from_bytes(Vec::new()),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                }),
                None,
                None,
            );
            (owner, outputs)
        });
        let hold = ctx.hold_fixture_renderer(Some("SID-continue")).await;
        let mut command = CommandDispatchContext::default();
        let prepared = crate::domains::activity::PreparedProtocolOutputs::from_slots_for_test(
            [crate::domains::activity::ProtocolOutputSlot::PendingSubresourceContinueEvents],
            ProtocolOutputPayloads::from_slot(super::NetworkPreparedOutputSlot::from_outputs(
                action,
            )),
        );
        tokio::time::timeout(
            Duration::from_secs(10),
            ctx.run_fixture_projection(&mut command, move |driver, context| {
                Box::pin(async move {
                    prepared.project_using(driver, owner, context)?;
                    context.context_mut().protocol_events_mut().push(
                        crate::conn::BackgroundProtocolEvent::inspector_message(
                            json!({"method": "Runtime.consoleAPICalled", "params": {"args": []}}),
                            None,
                        ),
                    );
                    Ok(())
                })
            }),
        )
        .await
        .expect("an independent observation must finish while the Native acknowledgement is held")
        .unwrap();

        assert!(
            command
                .take_protocol_events()
                .iter()
                .any(|event| event.protocol_method() == Some("Runtime.consoleAPICalled"))
        );
        let pending = ctx
            .with_fixture(CdpConnection::take_scheduler_events)
            .into_iter()
            .find_map(|event| match event {
                crate::conn::CdpSchedulerEvent::ProtocolTaskPrepared { pending } => Some(pending),
                _ => None,
            })
            .expect("the continuation remains independently supervised");
        let mut completion = Box::pin(pending.wait());
        assert!(completion.as_mut().now_or_never().is_none());
        drop(hold);
        let completed = tokio::time::timeout(Duration::from_secs(10), completion)
            .await
            .unwrap();
        ctx.handle()
            .with_state(|state| state.complete_owned_protocol_scheduler_work(completed))
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prepared_subresource_continue_rejects_replacement_id_and_handle_collision() {
        let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
        let mut bc = BrowserContext::new("BID-collision".into());
        bc.set_active_target_id("TID-collision");
        bc.attach_active_session("SID-collision");
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

        let old_owner = ctx.with_fixture(|conn| {
            conn.target_page_residence_identity_for_session(Some("SID-collision"))
                .expect("old Page residence should exist")
        });
        let reused_handle = SubresourceNetworkRequestHandle::new(9);
        ctx.with_fixture(|conn| {
            assert!(conn.register_in_flight_subresource_fetch_request_for_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-collision"),
                Some("FETCH-old".to_owned()),
                pending_request_for_page(old_owner, 7, "NETWORK-old", reused_handle),
            ))
        });
        let event =
            PendingSubresourceContinueEvent::ResponsePaused(PendingSubresourceResponseInfo {
                request: moli_page_types::SubresourceRequestData {
                    url: Url::parse("https://example.test/old").unwrap(),
                    method: "GET".to_owned(),
                    headers: Vec::new().into(),
                    body: None,
                    body_bytes: None,
                    load_metadata: None,
                    cookie_report: None,
                },
                internal_id: 7,
                final_url: Url::parse("https://example.test/old").unwrap(),
                resource_type: SubresourceResourceType::Fetch,
                request_include_credentials: false,
                network_request_headers: None,
                response_status: 200,
                response_headers: Vec::new(),
                response_body: SubresourceResponseBody::from_bytes(b"old".to_vec()),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
            });
        let old_action = ctx
            .with_fixture(|conn| {
                crate::domains::activity::PreparedSubresourceContinueAction::capture_for_test(
                    conn,
                    Some("SID-collision"),
                    event,
                )
            })
            .expect("old continuation should capture its exact request state");

        ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot_mut(Some("SID-collision"))
                .expect("runtime owner should remain addressable")
                .replace_page_attachment_id_for_test()
        });
        let replacement_owner = ctx.with_fixture(|conn| {
            conn.target_page_residence_identity_for_session(Some("SID-collision"))
                .expect("replacement Page residence should exist")
        });
        ctx.with_fixture(|conn| {
            assert!(conn.register_in_flight_subresource_fetch_request_for_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-collision"),
                Some("FETCH-new".to_owned()),
                pending_request_for_page(replacement_owner, 7, "NETWORK-new", reused_handle),
            ))
        });

        let mut out = Vec::new();
        let command_owner = CommandOwnerScope::for_session("SID-collision");
        let mut prepared =
            ProtocolOutputPayloads::from_slot(super::NetworkPreparedOutputSlot::from_outputs(
                NetworkPreparedOutputs::from_prepared_subresource_continue_actions_for_test(vec![
                    old_action,
                ]),
            ));
        crate::domains::activity::project_frozen_slot_for_test(
            &mut ctx,
            crate::domains::activity::ProtocolOutputSlot::PendingSubresourceContinueEvents,
            &mut prepared,
            command_owner,
            &mut out,
        )
        .await;

        assert!(
            out.is_empty(),
            "stale continuation must not project an event for the replacement request"
        );
        ctx.with_fixture(|conn| { assert_eq!(
            conn.in_flight_subresource_fetch_request_id_for_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-collision"),
                7,
            )
            .as_deref(),
            Some("FETCH-new"),
            "stale apply must not claim the replacement request even when both renderer IDs collide"
        ) });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subresource_fetch_interception_drain_consumes_prepared_pause_without_page_readback() {
        let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-1");
        bc.attach_active_session("SID-1");
        assert!(bc.assign_attached_session_to_target("TID-1", "FETCH-SID".to_owned()));
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
        ctx.with_fixture(|conn| {
            assert!(conn.enable_network_listener_for_session_owner(Some("FETCH-SID")))
        });
        let page_owner = ctx.with_fixture(|conn| {
            conn.target_page_residence_identity_for_session(Some("SID-1"))
                .expect("test target should expose a Page residence identity")
        });
        let mut prepared =
            ProtocolOutputPayloads::from_slot(super::NetworkPreparedOutputSlot::from_outputs(
                NetworkPreparedOutputs::from_subresource_fetch_interception_for_test(page_owner),
            ));
        let owner = CommandOwnerScope::for_session("SID-1");
        let mut command_context = CommandDispatchContext::default();
        let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

        ctx.with_fixture(|conn| {
            super::project_subresource_fetch_interception(conn, &mut context, &mut prepared)
        });

        ctx.with_fixture(|conn| {
            assert!(
                conn.runtime_session_owner_slot(Some("SID-1"))
                    .expect("runtime owner slot should exist")
                    .loaded_page()
                    .is_none(),
                "prepared subresource fetch interception emission must not require a loaded page"
            )
        });
        let out = command_context
            .take_protocol_events()
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["method"], json!("Network.requestWillBeSent"));
        assert_eq!(out[0]["sessionId"], json!("FETCH-SID"));
        assert_eq!(out[0]["params"]["requestId"], json!("REQ-1"));
        assert_eq!(out[1]["method"], json!("Fetch.requestPaused"));
        assert_eq!(out[1]["sessionId"], json!("FETCH-SID"));
        assert_eq!(out[1]["params"]["requestId"], json!("FETCH-1"));
        assert_eq!(out[1]["params"]["networkId"], json!("REQ-1"));
        ctx.with_fixture(|conn| { assert!(
            conn.browser_context
                .as_ref()
                .unwrap()
                .active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-1"),
            "prepared emission should still register the paused request on the owner fetch state"
        ) });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subresource_fetch_interception_omits_network_events_without_listener() {
        let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-1");
        bc.attach_active_session("SID-1");
        assert!(bc.assign_attached_session_to_target("TID-1", "FETCH-SID".to_owned()));
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
        let page_owner = ctx.with_fixture(|conn| {
            conn.target_page_residence_identity_for_session(Some("SID-1"))
                .expect("test target should expose a Page residence identity")
        });
        let mut prepared =
            ProtocolOutputPayloads::from_slot(super::NetworkPreparedOutputSlot::from_outputs(
                NetworkPreparedOutputs::from_subresource_fetch_interception_for_test(page_owner),
            ));
        let owner = CommandOwnerScope::for_session("SID-1");
        let mut command_context = CommandDispatchContext::default();
        let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

        ctx.with_fixture(|conn| {
            super::project_subresource_fetch_interception(conn, &mut context, &mut prepared)
        });

        let out = command_context
            .take_protocol_events()
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], json!("Fetch.requestPaused"));
        assert_eq!(out[0]["sessionId"], json!("FETCH-SID"));
    }

    #[test]
    fn network_backlog_prepared_outputs_are_absent_without_loaded_observed_page() {
        let mut conn = crate::conn::CdpConnection::default();
        let owner = CommandOwnerScope::capture(&conn, None);
        assert_eq!(
            super::network_backlog_prepared_outputs_for_owner(&mut conn, &owner, None,).outputs(),
            &[]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concrete_network_request_ids_are_connection_unique_across_target_streams() {
        async fn page() -> impl IntoResponse {
            (
                [("content-type", "text/html")],
                r#"<!doctype html><script src="/tracked.js"></script>"#,
            )
        }

        async fn script() -> impl IntoResponse {
            (
                [("content-type", "application/javascript")],
                "globalThis.__network_backlog_script = true;",
            )
        }

        fn script_request_id(out: &[serde_json::Value], session_id: &str) -> String {
            out.iter()
                .find(|message| {
                    message["sessionId"] == json!(session_id)
                        && message["method"] == json!("Network.requestWillBeSent")
                        && message["params"]["type"] == json!("Script")
                })
                .and_then(|message| message["params"]["requestId"].as_str())
                .expect("concrete script request should carry a request id")
                .to_owned()
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/page", get(page))
                    .route("/tracked.js", get(script)),
            )
            .await
            .unwrap();
        });

        let page_url = format!("http://{addr}/page");
        let mut ctx = TestContext::new();
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-active");
        bc.attach_active_session("SID-active");
        bc.insert_page_target_host(PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            page_url.clone(),
        ));
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

        for (id, session_id) in [(1, "SID-active"), (2, "SID-background")] {
            ctx.process_async(serde_json::json!({
                "id": id,
                "method": "Network.enable",
                "sessionId": session_id
            }))
            .await;
            ctx.expect_result(id, serde_json::json!({}), Some(session_id));
        }

        ctx.install_navigation_fixture_for_session_owner(&page_url, Some("SID-active"))
            .await;
        ctx.install_navigation_fixture_for_session_owner(&page_url, Some("SID-background"))
            .await;
        wait_until_messages(
            &mut ctx,
            Some("SID-active"),
            "concrete script requests for both target streams",
            |messages| {
                ["SID-active", "SID-background"]
                    .into_iter()
                    .all(|session_id| {
                        messages.iter().any(|message| {
                            message["sessionId"] == json!(session_id)
                                && message["method"] == json!("Network.requestWillBeSent")
                                && message["params"]["type"] == json!("Script")
                        })
                    })
            },
        )
        .await;

        let active_request_id = script_request_id(&ctx.sent, "SID-active");
        let background_request_id = script_request_id(&ctx.sent, "SID-background");

        assert_ne!(
            active_request_id, background_request_id,
            "Network request ids must be allocated at connection scope, not per target slot"
        );
        for session_id in ["SID-active", "SID-background"] {
            assert_eq!(
                ctx.sent
                    .iter()
                    .filter(|message| {
                        message["sessionId"] == json!(session_id)
                            && message["method"] == json!("Network.requestWillBeSent")
                            && message["params"]["type"] == json!("Script")
                    })
                    .count(),
                1,
                "each concrete script request must be projected once per target stream"
            );
        }

        server.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concrete_websocket_events_emit_once_in_handshake_before_frame_order() {
        async fn page() -> impl IntoResponse {
            (
                [("content-type", "text/html")],
                "<!doctype html><body>ws</body>",
            )
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/page", get(page))
                    .route("/socket", get(websocket_echo_handler)),
            )
            .await
            .unwrap();
        });

        let page_url = format!("http://{addr}/page");
        let socket_url = format!("ws://{addr}/socket");
        let socket_literal = serde_json::to_string(&socket_url).unwrap();
        let mut ctx = TestContext::new();
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-1");
        bc.attach_active_session("SID-1");
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
        ctx.install_navigation_fixture_for_session_owner(&page_url, Some("SID-1"))
            .await;
        ctx.process_async(serde_json::json!({
            "id": 2,
            "method": "Network.enable",
            "sessionId": "SID-1"
        }))
        .await;
        ctx.expect_result(2, serde_json::json!({}), Some("SID-1"));
        ctx.sent.clear();

        ctx.process_async(serde_json::json!({
            "id": 3,
            "method": "Runtime.evaluate",
            "sessionId": "SID-1",
            "params": {
                "awaitPromise": true,
                "expression": format!(r#"new Promise(resolve => {{
                    const socket = new WebSocket({socket_literal});
                    let echoed = 'error';
                    socket.addEventListener('open', () => socket.send('hello'));
                    socket.addEventListener('message', event => {{
                        echoed = event.data;
                        socket.close(1000, 'done');
                    }});
                    socket.addEventListener('close', () => resolve(echoed));
                    socket.addEventListener('error', () => resolve('error'));
                }})"#)
            }
        }))
        .await;
        wait_until_message(
            &mut ctx,
            "SID-1",
            "websocket Runtime.evaluate response",
            |message| message["id"] == json!(3),
        )
        .await;
        ctx.expect_result(
            3,
            serde_json::json!({ "result": { "type": "string", "value": "hello" }}),
            Some("SID-1"),
        );
        wait_until_messages(
            &mut ctx,
            Some("SID-1"),
            "complete concrete WebSocket Network sequence",
            |messages| {
                [
                    "Network.webSocketCreated",
                    "Network.webSocketWillSendHandshakeRequest",
                    "Network.webSocketHandshakeResponseReceived",
                    "Network.webSocketFrameSent",
                    "Network.webSocketFrameReceived",
                    "Network.webSocketClosed",
                ]
                .into_iter()
                .all(|method| {
                    messages
                        .iter()
                        .any(|message| message["method"] == json!(method))
                })
            },
        )
        .await;

        let network_messages = ctx
            .sent
            .iter()
            .filter(|message| message["method"].as_str().is_some())
            .collect::<Vec<_>>();
        let methods = network_messages
            .iter()
            .filter_map(|message| message["method"].as_str())
            .collect::<Vec<_>>();
        let created_index = methods
            .iter()
            .position(|method| *method == "Network.webSocketCreated")
            .expect("created event should be emitted");
        let request_index = methods
            .iter()
            .position(|method| *method == "Network.webSocketWillSendHandshakeRequest")
            .expect("handshake request event should be emitted");
        let response_index = methods
            .iter()
            .position(|method| *method == "Network.webSocketHandshakeResponseReceived")
            .expect("handshake response event should be emitted");
        let frame_index = methods
            .iter()
            .position(|method| {
                matches!(
                    *method,
                    "Network.webSocketFrameSent" | "Network.webSocketFrameReceived"
                )
            })
            .expect("frame event should be emitted");

        assert!(
            created_index < request_index
                && request_index < response_index
                && response_index < frame_index,
            "WebSocket Network events must preserve Chromium-style handshake-before-frame order: {methods:?}"
        );

        let request_id = network_messages[created_index]["params"]["requestId"]
            .as_str()
            .expect("created requestId")
            .to_owned();
        for index in [request_index, response_index, frame_index] {
            assert_eq!(
                network_messages[index]["params"]["requestId"], request_id,
                "handshake and frame events should share the WebSocket Network requestId"
            );
        }
        for method in [
            "Network.webSocketCreated",
            "Network.webSocketWillSendHandshakeRequest",
            "Network.webSocketHandshakeResponseReceived",
            "Network.webSocketClosed",
        ] {
            assert_eq!(
                ctx.sent
                    .iter()
                    .filter(|message| {
                        message["method"] == json!(method)
                            && message["params"]["requestId"] == json!(request_id)
                    })
                    .count(),
                1,
                "{method} must be projected exactly once from its concrete record"
            );
        }

        server.abort();
    }
}
