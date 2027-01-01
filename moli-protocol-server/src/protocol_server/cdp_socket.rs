use std::time::Duration;

use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, Request},
    http::StatusCode,
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use moli_protocol_cdp::CdpFrontendRequest;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::create_response_with_body,
        protocol::{
            Role,
            frame::{
                Frame,
                coding::{Data, OpCode},
            },
        },
    },
};

use super::BrowserInstanceControl;
use crate::{cdp_frontend::CdpFrontendEndpoint, cdp_writer::spawn_socket_sink};

// Tungstenite retains its largest encoded frame in its write buffer. Limit
// individual frames, keeping each CDP message and its writer reservation intact.
const MAX_FRAME_PAYLOAD: usize = 128 * 1024;

fn text_frames(mut payload: Bytes) -> impl Iterator<Item = Message> {
    let mut kind = Data::Text;
    std::iter::from_fn(move || {
        if payload.is_empty() && kind == Data::Continue {
            return None;
        }
        let chunk = payload.split_to(payload.len().min(MAX_FRAME_PAYLOAD));
        let frame = Frame::message(chunk, OpCode::Data(kind), payload.is_empty());
        kind = Data::Continue;
        Some(Message::Frame(frame))
    })
}

// Axum's WebSocket exposes complete messages only. Use the same underlying
// tungstenite stack for CDP so the sender can emit continuation frames.
pub(super) type WebSocket = WebSocketStream<TokioIo<Upgraded>>;

pub(super) struct WebSocketUpgrade {
    response: Response,
    upgrade: OnUpgrade,
}

impl<S: Send + Sync> FromRequest<S> for WebSocketUpgrade {
    type Rejection = StatusCode;

    async fn from_request(mut request: Request, _: &S) -> Result<Self, StatusCode> {
        let response = create_response_with_body(&request, Body::empty)
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        let upgrade = request
            .extensions_mut()
            .remove::<OnUpgrade>()
            .ok_or(StatusCode::UPGRADE_REQUIRED)?;
        Ok(Self { response, upgrade })
    }
}

impl WebSocketUpgrade {
    pub(super) fn on_upgrade<F, Fut>(self, run: F) -> Response
    where
        F: FnOnce(WebSocket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        tokio::spawn(async move {
            if let Ok(io) = self.upgrade.await {
                let socket =
                    WebSocketStream::from_raw_socket(TokioIo::new(io), Role::Server, None).await;
                run(socket).await;
            }
        });
        self.response
    }
}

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
    let writer =
        socket_tx.with_flat_map(|text| futures_util::stream::iter(text_frames(text).map(Ok)));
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
                match message {
                    Message::Text(text) => {
                        let command = CdpFrontendRequest::parse_str(text.as_str());
                        if !endpoint.command(frontend_id, command).await {
                            break;
                        }
                    }
                    Message::Close(_) => return CdpSocketExit::PeerClose,
                    _ => {}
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
    // socket can flush tungstenite's queued reply.
    if let (CdpSocketExit::PeerClose, Ok(socket_tx)) = (exit, writer_finished_rx.await) {
        let mut socket = socket_tx
            .into_inner()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbound_frames_bound_payloads_even_for_exact_multiples() {
        for len in [
            0,
            1,
            MAX_FRAME_PAYLOAD,
            MAX_FRAME_PAYLOAD + 1,
            2 * MAX_FRAME_PAYLOAD,
        ] {
            let mut written = 0;
            let mut finished = false;
            for message in text_frames("x".repeat(len).into()) {
                assert!(!finished);
                let Message::Frame(frame) = message else {
                    panic!("expected a frame")
                };
                assert!(frame.payload().len() <= MAX_FRAME_PAYLOAD);
                let expected = if written == 0 {
                    Data::Text
                } else {
                    Data::Continue
                };
                assert_eq!(frame.header().opcode, OpCode::Data(expected));
                written += frame.payload().len();
                finished = frame.header().is_final;
                assert_eq!(finished, written == len);
            }
            assert!(finished);
            assert_eq!(written, len);
        }
    }

    #[tokio::test]
    async fn a_split_codepoint_reassembles_as_one_text_message_before_the_next() {
        let (server, client) = tokio::io::duplex(4096);
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut writer =
            server.with_flat_map(|text| futures_util::stream::iter(text_frames(text).map(Ok)));
        let text = format!(
            "{}🚀{}",
            "a".repeat(MAX_FRAME_PAYLOAD - 1),
            "b".repeat(MAX_FRAME_PAYLOAD)
        );
        tokio::join!(
            async {
                writer.send(text.clone().into()).await.unwrap();
                writer.send("next".into()).await.unwrap();
            },
            async {
                for expected in [text.as_str(), "next"] {
                    let msg = client.next().await.unwrap().unwrap();
                    assert_eq!(msg, Message::text(expected.to_owned()));
                }
            }
        );
    }
}
