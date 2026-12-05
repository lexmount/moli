use std::{io, ops::Range, pin::Pin, sync::Arc};

use futures_util::{Stream, StreamExt};

use anyhow::{Result, anyhow, ensure};
use moli_fetch::{FetchCancelHandle, StreamingRawResponse};
use moli_file_api::{BlobData, BlobReadCompletion, BlobSource, body_data::read_body_on_worker};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::types::{SubresourceResponseBody, SubresourceResponseBodyWriter};

/// A pending response body, independent of any Page, V8 context or decision
/// port. Reads start on demand and share the existing captured-body disk pool.
/// A fail/fulfill decision cancels the transfer without waiting for a reader.
#[derive(Clone, Debug)]
pub struct ResourceInterceptionBody {
    state: Arc<Mutex<BodyState>>,
    captured: Arc<parking_lot::Mutex<BodyCapture>>,
    cancel: FetchCancelHandle,
}

impl PartialEq for ResourceInterceptionBody {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for ResourceInterceptionBody {}

struct InterceptedByteStream(Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>);
impl std::fmt::Debug for InterceptedByteStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InterceptedByteStream")
    }
}

#[derive(Debug)]
enum BodyState {
    Receiving(BodyTransport),

    Complete,
    Failed(String),
}

#[derive(Debug)]
enum BodyTransport {
    Network(Box<StreamingRawResponse>),
    Stream(InterceptedByteStream),
    Pipe {
        chunks: mpsc::Receiver<Vec<u8>>,
        completion: oneshot::Receiver<Result<()>>,
    },
}

impl BodyTransport {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Network(response) => {
                if let Some(bytes) = response.next_chunk().await {
                    return Ok(Some(bytes));
                }
                response.finish().await?;
            }
            Self::Stream(stream) => {
                return stream
                    .0
                    .next()
                    .await
                    .transpose()
                    .map_err(|error| anyhow!(error));
            }
            Self::Pipe { chunks, completion } => {
                if let Some(bytes) = chunks.recv().await {
                    return Ok(Some(bytes));
                }
                completion.await??;
            }
        }
        Ok(None)
    }
}

/// Capture is separately accessible without waiting for a transport read.
/// Cancelling a Page consumer can seal its delivered prefix immediately.
#[derive(Debug)]
enum BodyCapture {
    Receiving(SubresourceResponseBodyWriter),
    Cached {
        body: SubresourceResponseBody,
        delivered: usize,
    },
    Complete(SubresourceResponseBody),
}

impl BodyCapture {
    fn len(&self) -> usize {
        match self {
            Self::Receiving(writer) => writer.len(),
            Self::Cached { delivered, .. } => *delivered,
            Self::Complete(body) => body.len(),
        }
    }

    fn read_chunk(&self, offset: usize, size: usize) -> std::io::Result<Vec<u8>> {
        match self {
            Self::Receiving(writer) => writer.read_chunk(offset, size),
            Self::Cached { body, delivered } => {
                body.read_chunk(offset, size.min(delivered.saturating_sub(offset)))
            }
            Self::Complete(body) => body.read_chunk(offset, size),
        }
    }

    fn finish(&mut self) -> SubresourceResponseBody {
        if let Self::Receiving(writer) = self {
            *self = Self::Complete(std::mem::take(writer).finish_with_buffered_tail());
        } else if let Self::Cached { body, delivered } = self {
            *self = Self::Complete(body.prefix(*delivered));
        }
        let Self::Complete(body) = self else {
            unreachable!("capture was sealed above")
        };
        body.clone()
    }
}

#[derive(Clone, Debug)]
struct CapturedBodySource(Arc<parking_lot::Mutex<BodyCapture>>);

impl BlobSource for CapturedBodySource {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        let captured = self.0.clone();
        read_body_on_worker(move || {
            let result = {
                let capture = captured.lock();
                match &*capture {
                    BodyCapture::Complete(body) | BodyCapture::Cached { body, .. } => {
                        let body = body.clone();
                        drop(capture);
                        body.read_chunk(range.start, range.len())
                    }
                    BodyCapture::Receiving(writer) => writer.read_chunk(range.start, range.len()),
                }
            };
            complete(result.and_then(|bytes| {
                if bytes.len() == range.len() {
                    Ok(bytes)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "captured body is incomplete",
                    ))
                }
            }));
        });
    }
}

impl ResourceInterceptionBody {
    pub(crate) fn new(
        response: StreamingRawResponse,
        disk_pool: Option<moli_disk_pool::DiskPool>,
    ) -> Self {
        let capture = match response.body_backing() {
            Some(data) => BodyCapture::Cached {
                body: SubresourceResponseBody::from_body_data(data.clone()),
                delivered: 0,
            },
            None => {
                BodyCapture::Receiving(SubresourceResponseBodyWriter::with_disk_pool(disk_pool))
            }
        };
        let cancel = response.cancellation_handle();
        Self::receiving(BodyTransport::Network(Box::new(response)), cancel, capture)
    }

    pub(crate) fn from_pipe(
        chunks: mpsc::Receiver<Vec<u8>>,
        completion: oneshot::Receiver<Result<()>>,
        cancel: FetchCancelHandle,
        disk_pool: Option<moli_disk_pool::DiskPool>,
    ) -> Self {
        Self::receiving(
            BodyTransport::Pipe { chunks, completion },
            cancel,
            BodyCapture::Receiving(SubresourceResponseBodyWriter::with_disk_pool(disk_pool)),
        )
    }

    fn receiving(body: BodyTransport, cancel: FetchCancelHandle, capture: BodyCapture) -> Self {
        Self {
            cancel,
            state: Arc::new(Mutex::new(BodyState::Receiving(body))),
            captured: Arc::new(parking_lot::Mutex::new(capture)),
        }
    }

    pub(crate) fn captured_blob(&self, delivered: usize) -> BlobData {
        if let Some(capture) = self.captured.try_lock()
            && let BodyCapture::Complete(body) = &*capture
            && delivered <= body.len()
            && let Some(data) = body.blob_data()
        {
            return data.slice(0..delivered);
        }
        BlobData::from_source(
            Arc::new(CapturedBodySource(self.captured.clone())),
            delivered,
        )
    }

    pub(crate) fn captured_len(&self) -> usize {
        self.captured.lock().len()
    }

    pub(crate) fn from_stream(
        stream: impl Stream<Item = Result<Vec<u8>, String>> + Send + 'static,
        cancel: FetchCancelHandle,
        disk_pool: Option<moli_disk_pool::DiskPool>,
    ) -> Self {
        Self {
            cancel,
            state: Arc::new(Mutex::new(BodyState::Receiving(BodyTransport::Stream(
                InterceptedByteStream(Box::pin(stream)),
            )))),
            captured: Arc::new(parking_lot::Mutex::new(BodyCapture::Receiving(
                SubresourceResponseBodyWriter::with_disk_pool(disk_pool),
            ))),
        }
    }

    pub(crate) fn from_complete(body: SubresourceResponseBody) -> Self {
        Self {
            cancel: FetchCancelHandle::new(),
            state: Arc::new(Mutex::new(BodyState::Complete)),
            captured: Arc::new(parking_lot::Mutex::new(BodyCapture::Complete(body))),
        }
    }

    /// Retire this transfer, including a read currently waiting for body data.
    /// This does not consume or resume the interception decision port.
    pub fn cancellation_handle(&self) -> FetchCancelHandle {
        self.cancel.clone()
    }

    /// Move an unread transport directly to its terminal consumer. If a Fetch
    /// client already started reading, continue through the shared capture.
    pub async fn take_unread_response(&self) -> Option<StreamingRawResponse> {
        let mut state = self.state.lock().await;
        if self.captured.lock().len() != 0
            || !matches!(*state, BodyState::Receiving(BodyTransport::Network(_)))
        {
            return None;
        }
        let BodyState::Receiving(BodyTransport::Network(response)) = std::mem::replace(
            &mut *state,
            BodyState::Failed("response body transferred to download".into()),
        ) else {
            unreachable!()
        };
        Some(*response)
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        if let Ok(mut state) = self.state.try_lock()
            && matches!(*state, BodyState::Receiving(_))
        {
            // Retained protocol handles must not keep a retired transport or
            // its runtime lease alive. An active reader takes this same path
            // through receive() when cancellation wins its wait.
            *state = BodyState::Failed("net::ERR_ABORTED".into());
        }
        self.captured.lock().finish();
    }

    pub(crate) fn cancel_unfinished(&self) {
        let complete = matches!(*self.captured.lock(), BodyCapture::Complete(_));
        if !complete {
            self.cancel();
        }
    }

    /// Share the existing capture, bounded by bytes accepted by the consumer.
    /// This remains synchronous even if a protocol reader is waiting for EOF.
    pub(crate) fn finish_capture(&self, delivered: usize) -> SubresourceResponseBody {
        self.cancel();
        self.captured_response_body(delivered)
    }

    /// Share a prefix after the producer reached EOF, leaving other readers
    /// of the completed capture free to consume it independently.
    pub(crate) fn captured_response_body(&self, delivered: usize) -> SubresourceResponseBody {
        self.captured.lock().finish().prefix(delivered)
    }

    pub async fn capture(&self, limit: usize) -> Result<SubresourceResponseBody> {
        let mut state = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(anyhow!("net::ERR_ABORTED")),
            state = self.state.lock() => state,
        };
        loop {
            match &*state {
                BodyState::Complete => {
                    let body = self.captured.lock().finish();
                    ensure!(
                        body.len() <= limit,
                        "response body exceeds materialization limit"
                    );
                    return Ok(body);
                }
                BodyState::Failed(error) => return Err(anyhow!(error.clone())),
                BodyState::Receiving(_) => {
                    ensure!(
                        self.captured.lock().len() <= limit,
                        "response body exceeds materialization limit"
                    );
                }
            }
            let _ = self.receive(&mut state).await?;
        }
    }

    /// Returns available bytes without waiting for EOF. Only a read beyond the
    /// currently captured prefix waits for the next body chunk or terminal.
    pub async fn read_chunk(&self, offset: usize, size: usize) -> Result<(Vec<u8>, bool)> {
        let mut state = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(anyhow!("net::ERR_ABORTED")),
            state = self.state.lock() => state,
        };
        loop {
            match &*state {
                BodyState::Complete => {
                    let body = self.captured.lock().finish();
                    let bytes = body.read_chunk(offset, size)?;
                    let eof = offset.saturating_add(bytes.len()) >= body.len();
                    return Ok((bytes, eof));
                }
                BodyState::Failed(error) => return Err(anyhow!(error.clone())),
                BodyState::Receiving(_) => {
                    let available = {
                        let captured = self.captured.lock();
                        (offset < captured.len() || size == 0)
                            .then(|| captured.read_chunk(offset, size))
                    };
                    if let Some(bytes) = available {
                        return Ok((bytes?, false));
                    }
                    let start = self.captured.lock().len();
                    if let Some(bytes) = self.receive(&mut state).await?
                        && offset == start
                        && bytes.len() <= size
                    {
                        // The ordinary async XHR consumer can forward the
                        // original chunk instead of reading it back from disk.
                        return Ok((bytes, false));
                    }
                }
            }
        }
    }

    async fn receive(&self, state: &mut BodyState) -> Result<Option<Vec<u8>>> {
        let next = tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(anyhow!("net::ERR_ABORTED")),
            next = async {
                match state {
                    BodyState::Receiving(response) => {
                        response.next_chunk().await
                    }
                    BodyState::Complete | BodyState::Failed(_) => Ok(None),
                }
            } => next,
        };
        match next {
            Ok(Some(bytes)) => {
                let append = {
                    let mut capture = self.captured.lock();
                    match &mut *capture {
                        BodyCapture::Receiving(writer) if writer.may_write_to_disk(bytes.len()) => {
                            true
                        }
                        BodyCapture::Receiving(writer) => {
                            writer.append(&bytes);
                            return Ok(Some(bytes));
                        }
                        BodyCapture::Cached { delivered, .. } => {
                            *delivered += bytes.len();
                            return Ok(Some(bytes));
                        }
                        BodyCapture::Complete(_) => false,
                    }
                };
                if append {
                    let capture = self.captured.clone();
                    let bytes = tokio::task::spawn_blocking(move || {
                        if let BodyCapture::Receiving(writer) = &mut *capture.lock() {
                            writer.append(&bytes);
                            Some(bytes)
                        } else {
                            None
                        }
                    })
                    .await?;
                    if let Some(bytes) = bytes {
                        return Ok(Some(bytes));
                    }
                }
                *state = BodyState::Failed("net::ERR_ABORTED".into());
                return Err(anyhow!("net::ERR_ABORTED"));
            }
            Ok(None) => {
                self.captured.lock().finish();
                *state = BodyState::Complete;
            }
            Err(error) => {
                self.captured.lock().finish();
                *state = BodyState::Failed(format!("{error:#}"));
                return Err(error);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn download_takes_only_unread_transports_and_keeps_shared_cancellation() {
        for read_prefix in [false, true] {
            let (chunks, body_rx) = tokio::sync::mpsc::channel(1);
            let (complete, completion_rx) = tokio::sync::oneshot::channel();
            let cancel = FetchCancelHandle::new();
            let response = StreamingRawResponse::new(
                "https://capture.test/download".parse().unwrap(),
                200,
                Vec::new(),
                None,
                Vec::new(),
                false,
                Vec::new(),
                body_rx,
                cancel.clone(),
                completion_rx,
            );
            let body = ResourceInterceptionBody::new(response, None);
            chunks.try_send(b"first".to_vec()).unwrap();
            if read_prefix {
                assert_eq!(body.read_chunk(0, 5).await.unwrap().0, b"first");
                assert!(body.take_unread_response().await.is_none());
                chunks.try_send(b"second".to_vec()).unwrap();
                drop(chunks);
                complete.send(Ok(())).unwrap();
                assert_eq!(
                    body.capture(usize::MAX)
                        .await
                        .unwrap()
                        .materialize_bytes()
                        .unwrap(),
                    b"firstsecond"
                );
            } else {
                let mut response = body.take_unread_response().await.unwrap();
                assert!(body.take_unread_response().await.is_none());
                assert_eq!(response.next_chunk().await.unwrap(), b"first");
                body.cancellation_handle().cancel();
                assert!(cancel.is_cancelled());
            }
        }
    }

    #[tokio::test]
    async fn owned_stream_cancellation_releases_the_producer_and_retains_the_shared_prefix() {
        let (producer, events) = tokio::sync::mpsc::unbounded_channel::<Result<Vec<u8>, String>>();
        let stream = futures_util::stream::unfold(events, |mut events| async move {
            events.recv().await.map(|chunk| (chunk, events))
        });
        let body = ResourceInterceptionBody::from_stream(stream, FetchCancelHandle::new(), None);
        producer.send(Ok(vec![0, 0xff, 0x80, b'x'])).unwrap();
        assert_eq!(
            body.read_chunk(0, 4).await.unwrap(),
            (vec![0, 0xff, 0x80, b'x'], false)
        );
        let reader = body.clone();
        let waiting = tokio::spawn(async move { reader.capture(usize::MAX).await });
        tokio::task::yield_now().await;
        body.cancel();
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("net::ERR_ABORTED"));
        tokio::time::timeout(std::time::Duration::from_secs(1), producer.closed())
            .await
            .unwrap();
        assert_eq!(
            body.finish_capture(4).materialize_bytes().unwrap(),
            [0, 0xff, 0x80, b'x']
        );
    }

    #[tokio::test]
    async fn owned_stream_failure_preserves_the_native_raw_capture() {
        let stream = futures_util::stream::iter([
            Ok(vec![0, 0xff, 0x80, b'x']),
            Err("worker response failed".to_owned()),
        ]);
        let body = ResourceInterceptionBody::from_stream(stream, FetchCancelHandle::new(), None);
        assert!(
            body.capture(usize::MAX)
                .await
                .unwrap_err()
                .to_string()
                .contains("worker response failed")
        );
        assert_eq!(
            body.finish_capture(4).materialize_bytes().unwrap(),
            [0, 0xff, 0x80, b'x']
        );
    }

    #[tokio::test]
    async fn cancelling_page_capture_does_not_wait_for_a_protocol_reader() {
        let (chunks, body_rx) = tokio::sync::mpsc::channel(1);
        let (_complete, completion_rx) = tokio::sync::oneshot::channel();
        let response = StreamingRawResponse::new(
            "https://capture.test/body".parse().unwrap(),
            200,
            Vec::new(),
            None,
            Vec::new(),
            false,
            Vec::new(),
            body_rx,
            FetchCancelHandle::new(),
            completion_rx,
        );
        let body = ResourceInterceptionBody::new(response, None);
        chunks.try_send(b"first".to_vec()).unwrap();
        assert_eq!(body.read_chunk(0, 5).await.unwrap().0, b"first");
        let protocol_read = body.capture(usize::MAX);
        tokio::pin!(protocol_read);
        assert!(futures_util::poll!(&mut protocol_read).is_pending());
        let partial = body.finish_capture(3);
        assert_eq!(partial.materialize_bytes().unwrap(), b"fir");
        assert!(protocol_read.await.is_err());
        assert_eq!(
            body.finish_capture(5).materialize_bytes().unwrap(),
            b"first"
        );
    }

    #[tokio::test]
    async fn transport_failure_retains_the_shared_capture() {
        let (chunks, body_rx) = tokio::sync::mpsc::channel(1);
        let (complete, completion_rx) = tokio::sync::oneshot::channel();
        let response = StreamingRawResponse::new(
            "https://capture.test/body".parse().unwrap(),
            200,
            Vec::new(),
            None,
            Vec::new(),
            false,
            Vec::new(),
            body_rx,
            FetchCancelHandle::new(),
            completion_rx,
        );
        let body = ResourceInterceptionBody::new(response, None);
        chunks.try_send(b"partial".to_vec()).unwrap();
        drop(chunks);
        complete.send(Err(anyhow!("transport failed"))).unwrap();
        assert_eq!(body.read_chunk(0, 7).await.unwrap().0, b"partial");
        assert!(body.read_chunk(7, 1).await.is_err());
        assert_eq!(
            body.finish_capture(7).materialize_bytes().unwrap(),
            b"partial"
        );
    }
}
