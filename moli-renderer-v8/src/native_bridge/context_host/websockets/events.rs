use super::super::PageScriptHost;
use crate::types::{
    ScriptNetworkOutputItem, SubresourceNetworkRecord, SubresourceResourceType,
    WebSocketFrameDirection, WebSocketFrameOpcode, WebSocketLifecycleEvent, WebSocketNetworkEvent,
};

impl PageScriptHost {
    pub(crate) fn record_websocket_open(
        &mut self,
        socket_id: u64,
        request_headers: moli_fetch::RequestHeaders,
        response_status: u16,
        response_headers: moli_fetch::ResponseHeaders,
    ) {
        let response_headers = response_headers.into_iter().collect::<Vec<_>>();
        let Some(state) = self.websockets.get_mut(&socket_id) else {
            return;
        };
        let cookie_set_reports = state
            .resource_loader
            .as_ref()
            .map_or_else(Vec::new, |loader| {
                loader.request_client().store_websocket_response_cookies(
                    &state.url,
                    &response_headers,
                    &state.cookie_context,
                )
            });
        let document_url = state.document_url.clone();
        let frame_id = state.frame_id.clone();
        let url = state.url.clone();
        state.opened = true;
        self.push_network_output_item(ScriptNetworkOutputItem::WebSocketLifecycleEvent(
            WebSocketLifecycleEvent::open(socket_id, document_url.clone(), url.clone()),
        ));
        self.push_network_output_item(ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(
            SubresourceNetworkRecord::success(
                frame_id,
                document_url,
                url.clone(),
                "GET".to_owned(),
                request_headers,
                None,
                SubresourceResourceType::WebSocket,
                None,
                Default::default(),
                url,
                response_status,
                response_headers,
                String::new(),
                cookie_set_reports,
            )
            .with_websocket_socket_id(socket_id),
        )));
        self.note_subresource_activity();
    }

    pub(crate) fn record_websocket_failure(&mut self, socket_id: u64, error_text: String) {
        let Some(state) = self.websockets.get(&socket_id) else {
            return;
        };
        let document_url = state.document_url.clone();
        let frame_id = state.frame_id.clone();
        let url = state.url.clone();
        let opened = state.opened;
        self.push_network_output_item(ScriptNetworkOutputItem::WebSocketLifecycleEvent(
            WebSocketLifecycleEvent::error(
                socket_id,
                document_url.clone(),
                url.clone(),
                error_text.clone(),
            ),
        ));
        if opened {
            self.note_subresource_activity();
            return;
        }
        self.push_network_output_item(ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(
            SubresourceNetworkRecord::failure(
                frame_id,
                document_url,
                url,
                "GET".to_owned(),
                Default::default(),
                None,
                SubresourceResourceType::WebSocket,
                error_text,
            )
            .with_websocket_socket_id(socket_id),
        )));
        self.note_subresource_activity();
    }

    pub(crate) fn record_websocket_closing(&mut self, socket_id: u64) {
        let Some(state) = self.websockets.get(&socket_id) else {
            return;
        };
        let document_url = state.document_url.clone();
        let url = state.url.clone();
        self.push_network_output_item(ScriptNetworkOutputItem::WebSocketLifecycleEvent(
            WebSocketLifecycleEvent::closing(socket_id, document_url, url),
        ));
        self.note_subresource_activity();
    }

    pub(crate) fn record_websocket_close(
        &mut self,
        socket_id: u64,
        code: u16,
        reason: String,
        was_clean: bool,
    ) {
        let Some(state) = self.websockets.get(&socket_id) else {
            return;
        };
        let document_url = state.document_url.clone();
        let url = state.url.clone();
        self.push_network_output_item(ScriptNetworkOutputItem::WebSocketLifecycleEvent(
            WebSocketLifecycleEvent::close(socket_id, document_url, url, code, reason, was_clean),
        ));
        self.note_subresource_activity();
    }

    pub(crate) fn record_websocket_frame(
        &mut self,
        socket_id: u64,
        direction: WebSocketFrameDirection,
        opcode: WebSocketFrameOpcode,
        payload_length: usize,
    ) {
        let Some(state) = self.websockets.get(&socket_id) else {
            return;
        };
        let document_url = state.document_url.clone();
        let url = state.url.clone();
        self.push_network_output_item(ScriptNetworkOutputItem::WebSocketNetworkEvent(
            WebSocketNetworkEvent::new(
                socket_id,
                document_url,
                url,
                direction,
                opcode,
                payload_length,
            ),
        ));
        self.note_subresource_activity();
    }
}
