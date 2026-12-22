use std::{
    io::{self, Read, Write},
    os::fd::OwnedFd,
    pin::Pin,
    task::{Context as TaskContext, Poll, ready},
};

use anyhow::{Context, Result};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
    ReadBuf,
};

use super::{BrowserInstanceControl, ProtocolServer, cdp_stream::MAX_INBOUND_MESSAGE_BYTES};

struct PipeFd(tokio::io::unix::AsyncFd<std::fs::File>);

impl PipeFd {
    fn new(file: std::fs::File) -> io::Result<Self> {
        socket2::SockRef::from(&file).set_nonblocking(true)?;
        // SAFETY: AsyncFd owns the File and its descriptor until deregistration.
        let fd = unsafe { tokio::io::unix::AsyncFd::register(file)? };
        Ok(Self(fd))
    }
}

impl AsyncRead for PipeFd {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut guard = ready!(self.0.poll_read_ready(cx))?;
            match guard.try_io(|fd| fd.get_ref().read(buf.initialize_unfilled())) {
                Ok(Ok(length)) => {
                    buf.advance(length);
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(error)) => return Poll::Ready(Err(error)),
                Err(_) => continue,
            }
        }
    }
}

impl AsyncWrite for PipeFd {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut guard = ready!(self.0.poll_write_ready(cx))?;
            match guard.try_io(|fd| fd.get_ref().write(buf)) {
                Ok(result) => return Poll::Ready(result),
                Err(_) => continue,
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl ProtocolServer {
    /// Serves one browser-level CDP session over the Chromium pipe protocol:
    /// NUL-terminated JSON messages are read from `input` and written to
    /// `output`. No socket is bound. The caller hands over ownership of both
    /// descriptors, which are closed when the session ends.
    pub async fn serve_pipe(&self, input: OwnedFd, output: OwnedFd) -> Result<()> {
        self.serve_pipe_io(
            PipeFd::new(std::fs::File::from(input))?,
            PipeFd::new(std::fs::File::from(output))?,
        )
        .await
    }

    async fn serve_pipe_io(
        &self,
        input: impl AsyncRead + Unpin,
        output: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Result<()> {
        self.serve_cdp_messages(
            messages(input),
            writer(output),
            BrowserInstanceControl::new(),
        )
        .await
    }
}

fn messages(input: impl AsyncRead + Unpin) -> impl futures_util::Stream<Item = Result<String>> {
    futures_util::stream::try_unfold(BufReader::new(input), |mut reader| async move {
        let mut frame = Vec::new();
        if !read_frame(&mut reader, &mut frame, MAX_INBOUND_MESSAGE_BYTES).await? {
            return Ok(None);
        }
        let text = String::from_utf8(frame).context("CDP pipe message is not UTF-8")?;
        Ok(Some((text, reader)))
    })
}

fn writer(output: impl AsyncWrite + Unpin) -> impl futures_util::Sink<axum::body::Bytes> {
    futures_util::sink::unfold(output, |mut output, text: axum::body::Bytes| async move {
        output.write_all(&text).await?;
        output.write_all(&[0]).await?;
        output.flush().await?;
        Ok::<_, std::io::Error>(output)
    })
}

#[cfg(test)]
pub(super) async fn run_pipe(
    input: impl AsyncRead + Unpin,
    output: impl AsyncWrite + Unpin + Send + 'static,
    endpoint: crate::cdp_frontend::CdpFrontendEndpoint,
    control: BrowserInstanceControl,
) -> Result<()> {
    super::cdp_stream::run_messages(messages(input), writer(output), endpoint, control).await
}

/// Reads one NUL-terminated message into `frame` (terminator removed). Returns
/// `false` at a clean EOF between messages. A message longer than `max` bytes
/// is rejected as soon as it exceeds the limit, before it is buffered in full.
async fn read_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    frame: &mut Vec<u8>,
    max: usize,
) -> Result<bool> {
    frame.clear();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    let count = reader
        .take(limit)
        .read_until(0, frame)
        .await
        .context("CDP pipe read failed")?;
    if count == 0 {
        return Ok(false);
    }
    if frame.last() != Some(&0) {
        anyhow::ensure!(frame.len() <= max, "CDP pipe message exceeds {max} bytes");
        anyhow::bail!("unterminated CDP pipe message");
    }
    frame.pop();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServerConfig;
    use serde_json::Value;
    use tokio::io::AsyncReadExt;

    async fn exercise_pipe(close_command: bool) {
        let (client_input, server_input) = std::os::unix::net::UnixStream::pair().unwrap();
        let (server_output, client_output) = std::os::unix::net::UnixStream::pair().unwrap();
        let server_input = PipeFd::new(std::fs::File::from(std::os::fd::OwnedFd::from(
            server_input,
        )))
        .unwrap();
        let server_output = PipeFd::new(std::fs::File::from(std::os::fd::OwnedFd::from(
            server_output,
        )))
        .unwrap();
        client_input.set_nonblocking(true).unwrap();
        client_output.set_nonblocking(true).unwrap();
        let client_input = tokio::net::UnixStream::from_std(client_input).unwrap();
        let client_output = tokio::net::UnixStream::from_std(client_output).unwrap();
        let server = ProtocolServer::new(ServerConfig::default());
        let serving =
            tokio::spawn(async move { server.serve_pipe_io(server_input, server_output).await });
        let mut input = client_input;
        let mut output = BufReader::new(client_output);
        input
            .write_all(b"{\"id\":1,\"method\":\"Browser.")
            .await
            .unwrap();
        input.write_all(b"getVersion\"}\0{\"id\":2,\"method\":\"Target.createTarget\",\"params\":{\"url\":\"about:blank\"}}\0").await.unwrap();
        let mut replies = Vec::new();
        while replies.len() < 2 {
            let mut frame = Vec::new();
            output.read_until(0, &mut frame).await.unwrap();
            assert_eq!(frame.pop(), Some(0));
            let response: Value = serde_json::from_slice(&frame).unwrap();
            if response.get("id").is_some() {
                replies.push(response);
            }
        }
        assert!(
            replies
                .iter()
                .any(|r| r["id"] == 1 && r["result"]["product"].is_string())
        );
        assert!(
            replies
                .iter()
                .any(|r| r["id"] == 2 && r["result"]["targetId"].is_string())
        );
        if close_command {
            input
                .write_all(b"{\"id\":-9999,\"method\":\"Browser.close\",\"params\":{}}\0")
                .await
                .unwrap();
        } else {
            input.shutdown().await.unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let mut tail = Vec::new();
        output.read_to_end(&mut tail).await.unwrap();
        if close_command {
            assert!(
                tail.split(|&byte| byte == 0)
                    .filter(|frame| !frame.is_empty())
                    .map(|frame| serde_json::from_slice::<Value>(frame).unwrap())
                    .any(|reply| reply == serde_json::json!({"id": -9999, "result": {}})),
                "Browser.close must acknowledge Playwright's request before shutting down"
            );
        }
    }
    async fn frame_result(input: &[u8], max: usize) -> Result<Option<Vec<u8>>> {
        let mut reader = BufReader::new(input);
        let mut frame = Vec::new();
        Ok(read_frame(&mut reader, &mut frame, max)
            .await?
            .then_some(frame))
    }

    #[tokio::test]
    async fn read_frame_enforces_the_inbound_limit_before_buffering_the_message() {
        assert_eq!(
            frame_result(b"{}\0", 2).await.unwrap(),
            Some(b"{}".to_vec())
        );
        assert_eq!(frame_result(b"", 2).await.unwrap(), None);
        let oversize = frame_result(&[b'a'; 4096], 2).await.unwrap_err();
        assert!(
            oversize.to_string().contains("exceeds 2 bytes"),
            "{oversize:#}"
        );
        let oversize_terminated = frame_result(b"abc\0", 2).await.unwrap_err();
        assert!(
            oversize_terminated.to_string().contains("exceeds 2 bytes"),
            "{oversize_terminated:#}"
        );
        let unterminated = frame_result(b"ab", 2).await.unwrap_err();
        assert!(
            unterminated.to_string().contains("unterminated"),
            "{unterminated:#}"
        );
    }

    #[tokio::test]
    async fn pipe_routes_fragmented_commands_and_stops_on_eof() {
        exercise_pipe(false).await;
    }

    #[tokio::test]
    async fn pipe_browser_close_stops_with_input_still_open() {
        exercise_pipe(true).await;
    }
}
