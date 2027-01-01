use std::time::Duration;

use axum_tws::{Config, Limits, WebSocket, WebSocketUpgrade};
use futures_util::SinkExt;

use super::MAX_INBOUND_MESSAGE_BYTES;
use crate::cdp_writer::DEFAULT_MAX_WRITER_MESSAGE_BYTES;

fn outbound_config() -> Config {
    // Keep each admitted CDP message in one frame. The socket can write the
    // header and payload separately and release the payload after the last write.
    Config::default().frame_size(DEFAULT_MAX_WRITER_MESSAGE_BYTES)
}

pub(super) fn configure(ws: WebSocketUpgrade) -> WebSocketUpgrade {
    // The inbound limit applies to both individual frames and reassembled messages.
    ws.limits(Limits::default().max_payload_len(Some(MAX_INBOUND_MESSAGE_BYTES)))
        .config(outbound_config())
}

pub(super) async fn flush_close_reply(socket: &mut WebSocket) {
    // A peer close queues its reply while reading. Bound the final flush in
    // case the peer stops reading before the handshake completes.
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.flush()).await;
}

#[cfg(test)]
mod tests {
    use std::{io::Cursor, sync::Arc};

    use axum::body::Bytes;
    use axum_tws::{Message, ServerBuilder};
    use futures_util::SinkExt;
    use tokio::io::AsyncReadExt;
    use tokio_tungstenite::tungstenite::protocol::frame::{
        FrameHeader,
        coding::{Data, OpCode},
    };

    #[tokio::test]
    async fn a_partial_write_keeps_one_frame_and_releases_its_payload_after_flush() {
        // Exceed the library's default 4 MiB frame size. A small pipe forces
        // partial writes without relying on platform TCP buffer sizes.
        const SIZE: usize = 4 * 1024 * 1024 + 1;
        let (server, mut reader) = tokio::io::duplex(8192);
        let mut socket = ServerBuilder::new()
            .config(super::outbound_config())
            .serve(server);
        let data: Arc<[u8]> = vec![b'x'; SIZE].into();
        let payload = Arc::downgrade(&data);
        let send = socket.send(Message::text(Bytes::from_owner(data)));
        tokio::pin!(send);
        assert!(futures_util::poll!(send.as_mut()).is_pending());
        assert!(
            payload.upgrade().is_some(),
            "pending frame owns the original bytes"
        );

        let mut header = [0; 10];
        reader.read_exact(&mut header).await.unwrap();
        let (frame, len) = FrameHeader::parse(&mut Cursor::new(header))
            .unwrap()
            .unwrap();
        assert!(frame.is_final);
        assert_eq!(frame.opcode, OpCode::Data(Data::Text));
        assert_eq!(len, SIZE as u64);
        let mut output = vec![0; SIZE];
        let (written, read) = tokio::join!(send, reader.read_exact(&mut output));
        written.unwrap();
        read.unwrap();
        assert!(output.iter().all(|&b| b == b'x'));
        assert!(
            payload.upgrade().is_none(),
            "flushed frame retained its bytes"
        );
        socket.send(Message::text("still open")).await.unwrap();
    }
}
