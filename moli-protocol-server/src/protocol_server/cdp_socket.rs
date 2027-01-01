use axum_tws::{Message, WebSocket, WebSocketError};
use futures_util::{SinkExt, StreamExt};
use moli_protocol_cdp::CdpFrontendRequest;

use super::{BrowserInstanceControl, websocket};
use crate::{cdp_frontend::CdpFrontendEndpoint, cdp_writer::spawn_socket_sink};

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
    let writer =
        socket_tx.with(|bytes| std::future::ready(Ok::<_, WebSocketError>(Message::text(bytes))));
    let (sink, mut writer_finished_rx) = spawn_socket_sink(writer);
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

    // Keep writer completion observable while command admission is backpressured.
    let exit = tokio::select! {
        biased;
        _ = &mut writer_finished_rx => CdpSocketExit::WriterFinished,
        _ = control.shutdown_requested() => CdpSocketExit::TransportClose,
        _ = endpoint.wait_for_shutdown() => CdpSocketExit::TransportClose,
        exit = async {
            while let Some(Ok(message)) = socket_rx.next().await {
                if message.is_close() {
                    return CdpSocketExit::PeerClose;
                }
                if let Some(text) = message.as_text() {
                    let command = CdpFrontendRequest::parse_str(text);
                    if !endpoint.command(frontend_id, command).await {
                        break;
                    }
                }
            }
            CdpSocketExit::TransportClose
        } => exit,
    };
    if matches!(exit, CdpSocketExit::WriterFinished) {
        return true;
    }
    socket_sink.close();
    detach_guard.detach();
    // Chromium releases the transport on server-initiated closure.
    // On peer close, reuniting discards any unsent SplitSink slot so the
    // socket can flush the queued reply.
    if let (CdpSocketExit::PeerClose, Ok(socket_tx)) = (exit, writer_finished_rx.await) {
        let mut socket = socket_tx
            .into_inner()
            .reunite(socket_rx)
            .expect("matching CDP socket halves");
        websocket::flush_close_reply(&mut socket).await;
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
