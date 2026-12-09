use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use moli_protocol_cdp::CdpFrontendRequest;

use super::BrowserInstanceControl;
use crate::{cdp_frontend::CdpFrontendEndpoint, cdp_writer::spawn_socket_sink};

const PEER_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) enum CdpFrontendSocketKind {
    Browser,
    Target { target_id: String },
}

pub(super) async fn run_cdp_frontend_socket(
    socket: WebSocket,
    endpoint: CdpFrontendEndpoint,
    kind: CdpFrontendSocketKind,
    control: BrowserInstanceControl,
) -> bool {
    let Some(_connection) = control.connection() else {
        return false;
    };
    let (socket_tx, mut socket_rx) = socket.split();
    let (sink, mut writer_finished_rx) = spawn_socket_sink(socket_tx);
    let socket_sink = sink.clone();
    let frontend_id = match &kind {
        CdpFrontendSocketKind::Browser => endpoint.attach_browser(sink).await,
        CdpFrontendSocketKind::Target { target_id } => {
            endpoint.attach_target(target_id.clone(), sink).await
        }
    };
    let frontend_id = match frontend_id {
        Ok(frontend_id) => frontend_id,
        Err(error) => {
            tracing::warn!(?error, "failed to attach CDP WebSocket frontend");
            return false;
        }
    };
    let mut detach_guard = CdpFrontendDetachGuard {
        endpoint: endpoint.clone(),
        frontend_id: Some(frontend_id),
        kind: match kind {
            CdpFrontendSocketKind::Browser => CdpFrontendKind::Browser,
            CdpFrontendSocketKind::Target { .. } => CdpFrontendKind::Target,
        },
    };

    let exit = loop {
        tokio::select! {
            _ = control.shutdown_requested() => break CdpSocketExit::TransportClose,
            _ = endpoint.wait_for_shutdown() => break CdpSocketExit::TransportClose,
            _ = &mut writer_finished_rx => break CdpSocketExit::WriterFinished,
            maybe_message = socket_rx.next() => {
                let Some(Ok(message)) = maybe_message else {
                    break CdpSocketExit::TransportClose;
                };
                match message {
                    Message::Text(text) => {
                        let command = CdpFrontendRequest::parse_str(text.as_str());
                        if !endpoint.command(frontend_id, command).await {
                            break CdpSocketExit::TransportClose;
                        }
                    }
                    Message::Close(_) => break CdpSocketExit::PeerClose,
                    _ => {}
                }
            }
        }
    };
    if matches!(exit, CdpSocketExit::WriterFinished) {
        return true;
    }
    socket_sink.close();
    detach_guard.detach();
    // Chromium releases the transport on server-initiated closure.
    // On peer close, reuniting discards any unsent SplitSink slot so the
    // socket can flush tungstenite's queued reply.
    if let (CdpSocketExit::PeerClose, Ok(socket_tx)) = (exit, writer_finished_rx.await) {
        let mut socket = socket_tx
            .reunite(socket_rx)
            .expect("matching CDP socket halves");
        let _ = tokio::time::timeout(PEER_CLOSE_TIMEOUT, socket.flush()).await;
    }
    true
}

enum CdpSocketExit {
    WriterFinished,
    PeerClose,
    TransportClose,
}

enum CdpFrontendKind {
    Browser,
    Target,
}

struct CdpFrontendDetachGuard {
    endpoint: CdpFrontendEndpoint,
    frontend_id: Option<u64>,
    kind: CdpFrontendKind,
}

impl CdpFrontendDetachGuard {
    fn detach(&mut self) {
        let Some(frontend_id) = self.frontend_id.take() else {
            return;
        };
        match self.kind {
            CdpFrontendKind::Browser => self.endpoint.detach_browser(frontend_id),
            CdpFrontendKind::Target => self.endpoint.detach_target(frontend_id),
        }
    }
}

impl Drop for CdpFrontendDetachGuard {
    fn drop(&mut self) {
        self.detach();
    }
}
