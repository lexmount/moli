//! Minimal raw HTTP/2 server that records every request HEADERS frame's
//! stream id and priority fields, and answers a stream only when the test
//! says so. Keeping a stream open is what makes Chrome's dependency chain
//! observable: a new stream depends on an older stream that is still open.

use std::sync::Arc;

use anyhow::{Result, ensure};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{Notify, mpsc},
    task::JoinHandle,
};

use super::h2::{FLAG_PRIORITY, H2Priority};

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StreamHeaders {
    pub(crate) stream_id: u32,
    pub(crate) priority: Option<H2Priority>,
}

pub(crate) struct StreamRecorder {
    port: u16,
    headers: Arc<Mutex<Vec<StreamHeaders>>>,
    seen: Arc<Notify>,
    answer: mpsc::UnboundedSender<u32>,
    task: JoinHandle<()>,
}

impl StreamRecorder {
    pub(crate) async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let acceptor = super::recorder_tls_acceptor(&[b"h2"])?;
        let headers = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::new(Notify::new());
        let (answer, mut answers) = mpsc::unbounded_channel::<u32>();
        let task = tokio::spawn({
            let headers = Arc::clone(&headers);
            let seen = Arc::clone(&seen);
            async move {
                // One connection is expected; later ones are not served.
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut preface = [0; PREFACE.len()];
                if tls.read_exact(&mut preface).await.is_err() || preface != PREFACE {
                    return;
                }
                // Server SETTINGS (defaults) first, as RFC 9113 requires.
                if tls.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.is_err() {
                    return;
                }
                let (mut reader, mut writer) = tokio::io::split(tls);
                let reading = async {
                    loop {
                        let mut head = [0; 9];
                        reader.read_exact(&mut head).await?;
                        let length = (usize::from(head[0]) << 16)
                            | (usize::from(head[1]) << 8)
                            | usize::from(head[2]);
                        let mut payload = vec![0; length];
                        reader.read_exact(&mut payload).await?;
                        let stream_id =
                            u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
                        if head[3] == 0x1 {
                            let priority = (head[4] & FLAG_PRIORITY != 0).then(|| {
                                let at = usize::from(head[4] & 0x8 != 0);
                                let dep = u32::from_be_bytes([
                                    payload[at],
                                    payload[at + 1],
                                    payload[at + 2],
                                    payload[at + 3],
                                ]);
                                H2Priority {
                                    exclusive: dep & 0x8000_0000 != 0,
                                    depends_on: dep & 0x7fff_ffff,
                                    weight: u16::from(payload[at + 4]) + 1,
                                }
                            });
                            headers.lock().push(StreamHeaders {
                                stream_id,
                                priority,
                            });
                            seen.notify_one();
                        }
                    }
                    #[allow(unreachable_code)]
                    Ok::<(), std::io::Error>(())
                };
                let writing = async {
                    // SETTINGS ACK for the client's SETTINGS.
                    writer.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await?;
                    while let Some(stream_id) = answers.recv().await {
                        // HEADERS :status 200 (HPACK static index 8), END_STREAM.
                        let mut frame = vec![0, 0, 1, 0x1, 0x5];
                        frame.extend_from_slice(&stream_id.to_be_bytes());
                        frame.push(0x88);
                        writer.write_all(&frame).await?;
                    }
                    Ok::<(), std::io::Error>(())
                };
                let _ = tokio::join!(reading, writing);
            }
        });
        Ok(Self {
            port,
            headers,
            seen,
            answer,
            task,
        })
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.port)
    }

    /// Waits until `count` request HEADERS frames have arrived.
    pub(crate) async fn wait_for_headers(&self, count: usize) -> Result<Vec<StreamHeaders>> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let headers = self.headers.lock().clone();
            if headers.len() >= count {
                return Ok(headers);
            }
            ensure!(
                tokio::time::timeout_at(deadline, self.seen.notified())
                    .await
                    .is_ok(),
                "expected {count} request HEADERS, got {}",
                headers.len()
            );
        }
    }

    pub(crate) fn answer(&self, stream_id: u32) {
        let _ = self.answer.send(stream_id);
    }
}

impl Drop for StreamRecorder {
    fn drop(&mut self) {
        self.task.abort();
    }
}
