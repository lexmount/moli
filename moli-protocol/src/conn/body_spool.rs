use std::{
    io::{self, Write},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow};
use moli_disk_pool::DiskPool;
use moli_file_api::body_data::{BodyData, BodyDataWriter, DEFAULT_BODY_MEMORY_LIMIT};

const DEFAULT_MEMORY_LIMIT: usize = DEFAULT_BODY_MEMORY_LIMIT;
pub(crate) const DEFAULT_BODY_MATERIALIZE_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct CapturedBody {
    inner: Arc<CapturedBodyInner>,
}

/// Body data and a pending native transfer have different readiness semantics.
/// Keep that distinction through Fetch reads and IO rather than presenting an
/// unfinished transfer as an empty immutable CapturedBody.
#[derive(Clone, Debug)]
pub(crate) enum ProtocolResponseBody {
    Captured(CapturedBody),
    Network(moli_core::network::ResourceInterceptionBody),
}

impl From<CapturedBody> for ProtocolResponseBody {
    fn from(body: CapturedBody) -> Self {
        Self::Captured(body)
    }
}

impl ProtocolResponseBody {
    #[cfg(test)]
    pub(crate) fn captured(&self) -> Option<&CapturedBody> {
        match self {
            Self::Captured(body) => Some(body),
            Self::Network(_) => None,
        }
    }

    pub(crate) fn same_storage(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Captured(left), Self::Captured(right)) => left.same_storage(right),
            (Self::Network(left), Self::Network(right)) => left == right,
            _ => false,
        }
    }

    pub(crate) async fn materialize(self, limit: usize) -> Result<CapturedBody> {
        match self {
            Self::Captured(body) => Ok(body),
            Self::Network(body) => Ok(CapturedBody::from_subresource_response_body(
                &body.capture(limit).await?,
            )),
        }
    }
}

#[derive(Debug)]
enum CapturedBodyInner {
    Bytes(BodyData),
    Subresource(moli_core::page::SubresourceResponseBody),
}

impl super::CdpConnection {
    /// Browser-wide outputs use the connection partition. Page captures use
    /// the target's partition, even if another context is currently active.
    pub(crate) fn body_disk_pool(&self, target_id: Option<&str>) -> Option<DiskPool> {
        if let Some(target_id) = target_id {
            return self
                .browser_contexts()
                .find(|context| context.page_target(target_id).is_some())?
                .disk_pool();
        }
        self.initial_storage_partition.handles.owner().disk_pool()
    }
}

impl CapturedBody {
    /// Run body storage I/O and encoding away from the protocol LocalSet.
    /// Cancelling the waiter also aborts a job which has not started yet. An
    /// already running job owns only its immutable body, never protocol state.
    pub(crate) async fn process_in_worker<T: Send + 'static>(
        self,
        operation: impl FnOnce(Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        run_body_storage_work(move || operation(self)).await
    }

    pub(crate) fn same_storage(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub(crate) fn from_string(body: String) -> Self {
        Self::from_bytes(body.into_bytes())
    }

    pub(crate) fn from_bytes(body: impl Into<bytes::Bytes>) -> Self {
        Self {
            inner: Arc::new(CapturedBodyInner::Bytes(BodyData::from(body.into()))),
        }
    }

    pub(crate) fn from_shared_bytes(body: Arc<[u8]>) -> Self {
        Self::from_bytes(bytes::Bytes::from_owner(body))
    }

    #[cfg(test)]
    pub(crate) fn from_bytes_spooled(body: Vec<u8>) -> Self {
        Self::from_bytes_spooled_in(body, moli_file_api::body_data::shared_body_disk_pool())
    }

    pub(crate) fn from_bytes_spooled_in(body: Vec<u8>, pool: Option<DiskPool>) -> Self {
        if body.len() <= DEFAULT_MEMORY_LIMIT {
            return Self::from_bytes(body);
        }
        let mut writer = CapturedBodyWriter::with_disk_pool(pool);
        if writer.append(&body).is_ok()
            && let Ok(captured) = writer.finish()
        {
            return captured;
        }
        Self::from_bytes(body)
    }

    pub(crate) fn memory_bytes(&self) -> Option<bytes::Bytes> {
        match self.inner.as_ref() {
            CapturedBodyInner::Bytes(body) => body.bytes().cloned(),
            _ => None,
        }
    }

    pub(crate) fn from_subresource_response_body(
        body: &moli_core::page::SubresourceResponseBody,
    ) -> Self {
        Self {
            inner: Arc::new(CapturedBodyInner::Subresource(body.clone())),
        }
    }

    pub(crate) fn is_captured(&self) -> bool {
        !matches!(self.inner.as_ref(), CapturedBodyInner::Subresource(body) if !body.is_captured())
    }

    pub(crate) fn len(&self) -> usize {
        match self.inner.as_ref() {
            CapturedBodyInner::Bytes(body) => body.len(),
            CapturedBodyInner::Subresource(body) => body.len(),
        }
    }

    /// Shared subresource views can keep more storage alive than they expose.
    /// Preserve that backing charge through the protocol's body wrapper.
    pub(crate) fn retained_size_bytes(&self) -> usize {
        match self.inner.as_ref() {
            CapturedBodyInner::Subresource(body) => body.retained_size_bytes(),
            _ => self.len(),
        }
    }

    pub(crate) fn materialize_bytes_limited(&self, limit: usize) -> Result<Vec<u8>> {
        ensure_materialize_limit(self.len(), limit)?;
        self.materialize_bytes()
    }

    pub(crate) fn materialize_bytes(&self) -> Result<Vec<u8>> {
        self.read_range(0, self.len())
    }

    pub(crate) fn read_range(&self, offset: usize, len: usize) -> Result<Vec<u8>> {
        match self.inner.as_ref() {
            CapturedBodyInner::Bytes(body) => {
                body.read_range(offset, len).context("read body capture")
            }
            CapturedBodyInner::Subresource(body) => body
                .read_chunk(offset, len)
                .context("read captured subresource response body"),
        }
    }

    #[cfg(test)]
    pub(crate) fn materialize_lossy_string(&self) -> Result<String> {
        self.materialize_bytes()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    pub(crate) fn chunk_reader(&self, chunk_size: usize) -> Result<CapturedBodyChunkReader> {
        if chunk_size == 0 {
            return Err(anyhow!(
                "captured response body chunk size must be non-zero"
            ));
        }
        Ok(CapturedBodyChunkReader {
            body: self.clone(),
            offset: 0,
            chunk_size,
        })
    }
}

struct BodyWorkerTask<T>(tokio::task::JoinHandle<T>);

pub(crate) async fn run_body_storage_work<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let mut task = BodyWorkerTask(tokio::task::spawn_blocking(operation));
    (&mut task.0).await?
}

impl<T> Drop for BodyWorkerTask<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct CapturedBodyChunkReader {
    body: CapturedBody,
    offset: usize,
    chunk_size: usize,
}

impl CapturedBodyChunkReader {
    pub(crate) fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        let bytes = self.body.read_range(self.offset, self.chunk_size)?;
        self.offset = self.offset.saturating_add(bytes.len());
        Ok((!bytes.is_empty()).then_some(bytes))
    }
}

pub(crate) fn ensure_materialize_limit(len: usize, limit: usize) -> Result<()> {
    if len > limit {
        Err(anyhow!(
            "response body is {len} bytes, exceeds CDP materialization limit of {limit} bytes"
        ))
    } else {
        Ok(())
    }
}

impl PartialEq for CapturedBody {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.materialize_bytes().ok() == other.materialize_bytes().ok()
    }
}

impl Eq for CapturedBody {}

#[derive(Debug)]
pub(crate) struct CapturedBodyWriter(BodyDataWriter);

impl CapturedBodyWriter {
    pub(crate) fn with_disk_pool(pool: Option<DiskPool>) -> Self {
        Self(BodyDataWriter::new(DEFAULT_MEMORY_LIMIT, pool))
    }

    pub(crate) async fn append_async(&mut self, chunk: Vec<u8>) -> Result<Vec<u8>> {
        if !self.0.will_use_disk(chunk.len()) {
            self.append(&chunk)?;
            return Ok(chunk);
        }
        let mut writer = std::mem::replace(self, Self::with_disk_pool(None));
        let (writer, chunk, result) = run_body_storage_work(move || {
            let result = writer.append(&chunk);
            Ok((writer, chunk, result))
        })
        .await?;
        *self = writer;
        result?;
        Ok(chunk)
    }

    pub(crate) async fn finish_in_place_async(&mut self) -> Result<CapturedBody> {
        if !self.0.will_use_disk(0) {
            return self.finish_in_place();
        }
        let mut writer = std::mem::replace(self, Self::with_disk_pool(None));
        let (writer, result) = run_body_storage_work(move || {
            let result = writer.finish_in_place();
            Ok((writer, result))
        })
        .await?;
        *self = writer;
        result
    }

    #[cfg(test)]
    pub(crate) fn new(memory_limit: usize) -> Self {
        Self(BodyDataWriter::new(
            memory_limit,
            moli_file_api::body_data::shared_body_disk_pool(),
        ))
    }

    pub(crate) fn append(&mut self, bytes: &[u8]) -> Result<()> {
        Ok(self.0.try_append(bytes)?)
    }

    pub(crate) fn finish(mut self) -> Result<CapturedBody> {
        self.finish_in_place()
    }

    pub(crate) fn finish_in_place(&mut self) -> Result<CapturedBody> {
        Ok(CapturedBody {
            inner: Arc::new(CapturedBodyInner::Bytes(self.0.finish_in_place())),
        })
    }
}

impl Write for CapturedBodyWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.try_append(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_upload_shares_storage_with_transport_bytes() -> Result<()> {
        let upload = bytes::Bytes::from(vec![0, 255, 195, 40, 128, 65]);
        let original_storage = upload.as_ptr();
        let body = CapturedBody::from_bytes(upload.clone());
        let CapturedBodyInner::Bytes(captured) = body.inner.as_ref() else {
            panic!("captured upload must retain its shared bytes");
        };
        assert_eq!(
            captured.bytes().expect("memory backing").as_ptr(),
            original_storage
        );
        drop(upload);
        assert_eq!(body.materialize_bytes()?, [0, 255, 195, 40, 128, 65]);
        Ok(())
    }

    #[test]
    fn captured_body_writer_keeps_small_body_in_memory() -> Result<()> {
        let mut writer = CapturedBodyWriter::new(16);
        writer.append(b"hello")?;
        let body = writer.finish()?;

        assert_eq!(body.len(), 5);
        assert_eq!(body.materialize_bytes()?, b"hello");
        Ok(())
    }

    #[test]
    fn captured_body_writer_spills_large_body_to_file() -> Result<()> {
        let mut writer = CapturedBodyWriter::new(4);
        writer.append(b"hello")?;
        writer.append(b" world")?;
        let body = writer.finish()?;

        assert_eq!(body.len(), 11);
        assert_eq!(body.materialize_lossy_string()?, "hello world");
        assert!(body.memory_bytes().is_none());
        Ok(())
    }

    #[test]
    fn captured_body_from_bytes_spooled_reads_ranges_without_materializing_all() -> Result<()> {
        let body = CapturedBody::from_bytes_spooled(vec![b'a'; DEFAULT_MEMORY_LIMIT + 8]);

        assert_eq!(body.len(), DEFAULT_MEMORY_LIMIT + 8);
        assert_eq!(body.read_range(DEFAULT_MEMORY_LIMIT - 2, 6)?, vec![b'a'; 6]);
        assert!(body.read_range(body.len(), 16)?.is_empty());
        assert!(body.memory_bytes().is_none());
        Ok(())
    }

    #[test]
    fn captured_body_materialization_limit_rejects_large_body_before_read() -> Result<()> {
        let body = CapturedBody::from_bytes(b"hello".to_vec());
        assert_eq!(body.materialize_bytes_limited(5)?, b"hello");
        let error = body.materialize_bytes_limited(4).unwrap_err().to_string();
        assert_eq!(
            error,
            "response body is 5 bytes, exceeds CDP materialization limit of 4 bytes"
        );
        Ok(())
    }

    #[test]
    fn captured_body_memory_chunk_reader_reads_in_chunks() -> Result<()> {
        let body = CapturedBody::from_bytes(b"hello world".to_vec());

        let mut reader = body.chunk_reader(4)?;
        let mut chunks = Vec::new();
        while let Some(chunk) = reader.next_chunk()? {
            chunks.push(chunk);
        }

        assert_eq!(
            chunks,
            vec![b"hell".to_vec(), b"o wo".to_vec(), b"rld".to_vec()]
        );
        assert_eq!(body.materialize_bytes()?, b"hello world");
        Ok(())
    }

    #[test]
    fn captured_body_shared_memory_reads_without_copying_the_backing() -> Result<()> {
        let backing: Arc<[u8]> = Arc::from(&b"hello world"[..]);
        let body = CapturedBody::from_shared_bytes(backing.clone());

        assert_eq!(body.memory_bytes().unwrap().as_ptr(), backing.as_ptr());
        assert_eq!(body.read_range(6, 5)?, b"world");
        assert_eq!(body.materialize_bytes()?, b"hello world");
        Ok(())
    }

    #[test]
    fn captured_body_file_spool_chunk_reader_reads_in_chunks() -> Result<()> {
        let mut writer = CapturedBodyWriter::new(4);
        writer.append(b"hello world")?;
        let body = writer.finish()?;

        let mut reader = body.chunk_reader(5)?;
        let mut chunks = Vec::new();
        while let Some(chunk) = reader.next_chunk()? {
            chunks.push(chunk);
        }

        assert_eq!(
            chunks,
            vec![b"hello".to_vec(), b" worl".to_vec(), b"d".to_vec()]
        );
        Ok(())
    }

    #[test]
    fn captured_body_from_subresource_response_body_reads_shared_source() -> Result<()> {
        let subresource_body =
            moli_core::page::SubresourceResponseBody::from_bytes(b"hello world".to_vec());
        let body = CapturedBody::from_subresource_response_body(&subresource_body);

        assert!(matches!(
            body.inner.as_ref(),
            CapturedBodyInner::Subresource(_)
        ));
        assert_eq!(body.len(), 11);
        assert_eq!(body.materialize_bytes()?, b"hello world");
        assert_eq!(body.read_range(6, 5)?, b"world");

        let mut reader = body.chunk_reader(5)?;
        let mut chunks = Vec::new();
        while let Some(chunk) = reader.next_chunk()? {
            chunks.push(chunk);
        }

        assert_eq!(
            chunks,
            vec![b"hello".to_vec(), b" worl".to_vec(), b"d".to_vec()]
        );
        Ok(())
    }
}

#[cfg(test)]
mod worker_progress_tests {
    use super::*;

    #[tokio::test]
    async fn asynchronous_spool_write_keeps_its_prefix_and_typed_io_failure() -> Result<()> {
        let pool = moli_disk_pool::DiskPool::new(Some(16))?;
        let mut writer = CapturedBodyWriter(BodyDataWriter::new(4, Some(pool.clone())));
        assert_eq!(writer.append_async(b"hello".to_vec()).await?, b"hello");
        let reservation = pool
            .store(b"0123456789ab")?
            .expect("occupy remaining space");
        let error = writer.append_async(b" lost".to_vec()).await.unwrap_err();
        assert!(error.downcast_ref::<io::Error>().is_some());
        assert_eq!(
            writer.0.len(),
            5,
            "a failed write must retain the captured prefix"
        );
        drop(reservation);

        writer.append_async(b" world".to_vec()).await?;
        let body = writer.finish_in_place_async().await?;
        assert_eq!(body.len(), 11);
        assert_eq!(
            body.process_in_worker(|body| body.materialize_bytes())
                .await?,
            b"hello world"
        );
        Ok(())
    }

    struct ReleaseWorker(std::sync::Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)>);
    impl Drop for ReleaseWorker {
        fn drop(&mut self) {
            let (lock, changed) = &*self.0;
            *lock.lock() = true;
            changed.notify_all();
        }
    }

    #[tokio::test]
    async fn blocked_body_worker_does_not_hold_protocol_state_through_cancel_or_owner_exit() {
        tokio::task::LocalSet::new()
            .run_until(Box::pin(async {
                let body = CapturedBody::from_bytes_spooled(vec![b'x'; 1_100_000]);
                let weak_body = std::sync::Arc::downgrade(&body.inner);
                assert!(body.memory_bytes().is_none());
                let gate = std::sync::Arc::new((
                    parking_lot::Mutex::new(false),
                    parking_lot::Condvar::new(),
                ));
                let release = ReleaseWorker(gate.clone());
                let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
                let (exited_tx, exited_rx) = tokio::sync::oneshot::channel();
                let task = tokio::task::spawn_local(body.process_in_worker(move |body| {
                    entered_tx.send(()).unwrap();
                    let (lock, changed) = &*gate;
                    let mut released = lock.lock();
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while !*released {
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        assert!(!remaining.is_zero(), "body gate was not released");
                        changed.wait_for(&mut released, remaining);
                    }
                    let result = body
                        .materialize_bytes_limited(1_100_000)
                        .map(|bytes| bytes.len());
                    drop(body);
                    let _ = exited_tx.send(());
                    result
                }));
                entered_rx.await.unwrap();
                assert!(!task.is_finished());
                let owner = crate::conn::ProtocolStateOwner::new(crate::conn::CdpConnection::new());
                let handle = owner.handle();
                let command = moli_protocol_cdp::ParsedCdpCommand::from_serializable(
                    serde_json::json!({"id":55,"method":"Browser.getVersion"}),
                )
                .unwrap();
                let result = handle
                    .with_state(move |state| {
                        state.start_parsed_command_dispatch_with_context(
                            &command,
                            &mut crate::conn::CommandDispatchContext::default(),
                        )
                    })
                    .unwrap();
                let crate::conn::CdpCommandTaskStep::Complete(output) = result else {
                    panic!("independent browser query completes while the body worker is held")
                };
                let (messages, _) = output.into_parts();
                assert_eq!(messages[0]["id"], 55);
                assert!(messages[0]["result"]["product"].as_str().is_some());
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
                drop(owner);
                assert!(handle.with_state(|_| ()).is_err());
                // The independent worker has no protocol owner and can release its
                // original file even after the command and actor have exited.
                drop(release);
                exited_rx.await.unwrap();
                assert!(weak_body.upgrade().is_none());
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    while weak_body.strong_count() != 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("the storage cleanup must finish after its original worker exits");
                assert_eq!(weak_body.strong_count(), 0);
            }))
            .await;
    }
}
