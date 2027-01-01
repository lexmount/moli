use std::{sync::Arc, time::Duration};

use axum::{Router, routing::get};
use axum_tws::WebSocketUpgrade;
use futures_util::{SinkExt, StreamExt};
use moli_protocol_cdp::CdpFrontendRequest;
use tokio::{net::TcpListener, sync::Notify, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, Message, error::ProtocolError},
};

use super::{
    BrowserInstanceControl,
    cdp_socket::{CdpFrontendSocketKind, run_cdp_frontend_socket},
    websocket,
};
use crate::{
    cdp_frontend::{
        CdpAttachedFrontend, CdpControlResource, CdpControlResourceLease,
        CdpFrontendControlRequest, CdpFrontendEndpoint, CdpFrontendReceivers, cdp_frontend_channel,
    },
    cdp_writer::CdpSocketSink,
};

const FRONTEND_ID: u64 = 1;
const COMMAND: &str = r#"{"id":1,"method":"Browser.getVersion"}"#;
const DEADLINE: Duration = Duration::from_secs(2);

struct FullCommandQueue {
    endpoint: CdpFrontendEndpoint,
    receivers: CdpFrontendReceivers,
    backpressure: Arc<Notify>,
}

impl FullCommandQueue {
    async fn new() -> Self {
        let (mut endpoint, receivers) = cdp_frontend_channel();
        for _ in 0..receivers.command_rx.max_capacity() {
            assert!(
                endpoint
                    .command(FRONTEND_ID, CdpFrontendRequest::parse_str(COMMAND))
                    .await
            );
        }
        let backpressure = endpoint.observe_command_backpressure_for_test();
        Self {
            endpoint,
            receivers,
            backpressure,
        }
    }

    async fn attach_browser(&mut self) -> CdpSocketSink {
        let Some(CdpFrontendControlRequest::AttachBrowser {
            sink,
            completion_tx,
        }) = timeout(DEADLINE, self.receivers.control_rx.recv())
            .await
            .expect("frontend requests attachment")
        else {
            panic!("expected a browser frontend attach request");
        };
        let rollback = CdpControlResourceLease::new(
            self.receivers.control_tx.clone(),
            CdpControlResource::BrowserFrontend {
                session_id: "test-browser".into(),
                frontend_id: FRONTEND_ID,
            },
        );
        assert!(
            completion_tx
                .send(Ok(CdpAttachedFrontend {
                    frontend_id: FRONTEND_ID,
                    rollback,
                }))
                .is_ok()
        );
        sink
    }

    async fn close_writer_after_command_blocks(&self, sink: &CdpSocketSink) {
        timeout(DEADLINE, self.backpressure.notified())
            .await
            .expect("adapter attempts to submit a command to the full queue");
        sink.close();
        assert!(
            !timeout(DEADLINE, sink.flush())
                .await
                .expect("writer stops while the command queue is full")
        );
    }

    async fn assert_detached_with_queue_still_full(&mut self) {
        let detached = timeout(DEADLINE, self.receivers.control_rx.recv())
            .await
            .expect("frontend detaches after writer stops");
        assert!(matches!(
            detached,
            Some(CdpFrontendControlRequest::DetachBrowser {
                frontend_id: FRONTEND_ID
            })
        ));
        assert_eq!(
            self.receivers.command_rx.len(),
            self.receivers.command_rx.max_capacity(),
            "owner never drained the command queue"
        );
    }
}

#[tokio::test]
async fn websocket_writer_closes_while_command_queue_is_full() {
    let mut owner = FullCommandQueue::new().await;
    let endpoint = owner.endpoint.clone();
    let app = Router::new().route(
        "/",
        get(move |upgrade: WebSocketUpgrade| {
            let endpoint = endpoint.clone();
            async move {
                websocket::configure(upgrade).on_upgrade(move |socket| async move {
                    assert!(
                        run_cdp_frontend_socket(
                            socket,
                            endpoint,
                            CdpFrontendSocketKind::Browser,
                            BrowserInstanceControl::new(),
                        )
                        .await
                    );
                })
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut client, _) = connect_async(format!("ws://{addr}/")).await.unwrap();
    let sink = owner.attach_browser().await;

    client.send(Message::Text(COMMAND.into())).await.unwrap();
    owner.close_writer_after_command_blocks(&sink).await;

    let end = timeout(DEADLINE, client.next())
        .await
        .expect("WebSocket reaches EOF while the command queue is full");
    assert!(
        matches!(
            end,
            Some(Err(Error::Protocol(
                ProtocolError::ResetWithoutClosingHandshake
            ))) | None
        ),
        "expected transport EOF, got {end:?}"
    );
    owner.assert_detached_with_queue_still_full().await;
    server.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn pipe_writer_closes_while_command_queue_is_full() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    let mut owner = FullCommandQueue::new().await;
    let (mut client_input, input) = duplex(128);
    let (output, mut client_output) = duplex(128);
    let serving = tokio::spawn(super::cdp_pipe::run_pipe(
        input,
        output,
        owner.endpoint.clone(),
        BrowserInstanceControl::new(),
    ));
    let sink = owner.attach_browser().await;

    client_input
        .write_all(format!("{COMMAND}\0").as_bytes())
        .await
        .unwrap();
    owner.close_writer_after_command_blocks(&sink).await;

    let mut byte = [0];
    let count = timeout(DEADLINE, client_output.read(&mut byte))
        .await
        .expect("pipe reaches EOF while the command queue is full")
        .unwrap();
    assert_eq!(count, 0);
    owner.assert_detached_with_queue_still_full().await;
    serving.await.unwrap().unwrap();
}
