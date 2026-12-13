//! A transfer owns its cursor. Request clones and redirects share only the
//! immutable source, never the offset or a pending read.
use super::*;
use crate::UploadBody;
use curl::multi::MultiWaker;
use moli_file_api::{BlobData, body_data::run_on_shared_body_worker};
use std::{
    io::{self, Cursor, Seek},
    task::Poll,
};

const CHUNK: usize = 64 * 1024;

/// A transfer can pause after a read, so only curl's sent-byte counter
/// advances upload progress. A retry or redirect starts a fresh counter.
pub(super) struct UploadProgress {
    observer: crate::request::UploadObserver,
    total: usize,
    sent: Option<usize>,
    last_event: Instant,
}

impl UploadProgress {
    pub(super) fn new(request: &Request) -> Option<Self> {
        let observer = request.upload_observer.clone()?;
        if !request_sends_body(request) {
            return None;
        }
        Some(Self {
            observer,
            total: request.upload_len()?,
            sent: None,
            last_event: Instant::now(),
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub(super) fn report(&mut self, sent: usize) {
        if self.sent.is_some_and(|last| sent <= last) || sent > self.total {
            return;
        }
        // Coalesce intermediate updates, never the end of the body.
        if sent < self.total && self.last_event.elapsed() < Duration::from_millis(50) {
            return;
        }
        self.sent = Some(sent);
        self.last_event = Instant::now();
        (self.observer.0)(sent, self.total);
    }
}

pub(super) enum Upload {
    Buffered(Cursor<bytes::Bytes>),
    Blob(Box<BlobUpload>),
}

impl Default for Upload {
    fn default() -> Self {
        Self::Buffered(Cursor::default())
    }
}

impl Upload {
    pub(super) fn new(request: &Request, cancel: &FetchCancelHandle, waker: &MultiWaker) -> Self {
        if !request_sends_body(request) {
            return Self::default();
        }
        match request.upload_body() {
            None => Self::default(),
            Some(UploadBody::Bytes(bytes)) => Self::Buffered(Cursor::new(bytes)),
            Some(UploadBody::Blob(data)) => {
                let mut upload = Box::new(BlobUpload {
                    data,
                    offset: 0,
                    chunk: bytes::Bytes::new(),
                    pending: None,
                    paused: false,
                    cancel: cancel.clone(),
                    waker: waker.clone(),
                });
                // Keep failures on the first read ahead of header dispatch.
                upload.pull();
                Self::Blob(upload)
            }
        }
    }

    pub(super) fn before_start(&self) -> Poll<Result<()>> {
        match self {
            Self::Buffered(_) => Poll::Ready(Ok(())),
            Self::Blob(body) => body.readiness(),
        }
    }

    pub(super) fn resume_read(&mut self) -> bool {
        if let Self::Blob(body) = self
            && body.paused
            && body.readiness().is_ready()
        {
            body.paused = false;
            return true;
        }
        false
    }

    pub(super) fn read(&mut self, out: &mut [u8]) -> std::result::Result<usize, ReadError> {
        match self {
            Self::Buffered(cursor) => cursor.read(out).map_err(|_| ReadError::Abort),
            Self::Blob(body) => body.read(out),
        }
    }

    pub(super) fn seek(&mut self, from: SeekFrom) -> SeekResult {
        match self {
            Self::Buffered(cursor) => match cursor.seek(from) {
                Ok(_) => SeekResult::Ok,
                Err(_) => SeekResult::Fail,
            },
            Self::Blob(body) => {
                let pos = match from {
                    SeekFrom::Start(n) => usize::try_from(n).ok(),
                    SeekFrom::Current(n) => (body.offset as u64)
                        .checked_add_signed(n)
                        .and_then(|n| n.try_into().ok()),
                    SeekFrom::End(n) => (body.data.len() as u64)
                        .checked_add_signed(n)
                        .and_then(|n| n.try_into().ok()),
                };
                let Some(pos) = pos.filter(|&n| n <= body.data.len()) else {
                    return SeekResult::Fail;
                };
                if pos != body.offset {
                    body.offset = pos;
                    body.chunk = bytes::Bytes::new();
                    body.pending = None;
                    body.paused = false;
                }
                SeekResult::Ok
            }
        }
    }
}

type Slot = Mutex<Option<io::Result<Vec<u8>>>>;

pub(super) struct BlobUpload {
    data: BlobData,
    offset: usize,
    chunk: bytes::Bytes,
    pending: Option<Arc<Slot>>,
    paused: bool,
    cancel: FetchCancelHandle,
    waker: MultiWaker,
}

// A producer can drop its callback. Always wake the transfer, even on a
// cancelled read. A seek or a retired transfer invalidates just this slot.
struct Reply {
    slot: std::sync::Weak<Slot>,
    waker: MultiWaker,
}

impl Reply {
    fn finish(mut self, bytes: io::Result<Vec<u8>>) {
        if let Some(slot) = std::mem::take(&mut self.slot).upgrade() {
            *slot.lock() = Some(bytes);
            let _ = self.waker.wakeup();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.upgrade() {
            *slot.lock() = Some(Err(io::Error::other("Blob upload read cancelled")));
            let _ = self.waker.wakeup();
        }
    }
}

impl BlobUpload {
    fn pull(&mut self) {
        if self.offset == self.data.len() || self.cancel.is_cancelled() {
            return;
        }
        let end = self.offset.saturating_add(CHUNK).min(self.data.len());
        let data = self.data.slice(self.offset..end);
        let slot = Arc::new(Slot::default());
        let reply = Reply {
            slot: Arc::downgrade(&slot),
            waker: self.waker.clone(),
        };
        self.pending = Some(slot);
        run_on_shared_body_worker(move || {
            if reply.slot.strong_count() != 0 {
                data.read_all(Box::new(move |bytes| reply.finish(bytes)));
            }
        });
    }

    fn readiness(&self) -> Poll<Result<()>> {
        if self.cancel.is_cancelled() {
            return Poll::Ready(Err(crate::FetchCancelled.into()));
        }
        let Some(pending) = &self.pending else {
            return Poll::Ready(Ok(()));
        };
        match &*pending.lock() {
            None => Poll::Pending,
            Some(Err(error)) => Poll::Ready(Err(anyhow!("Blob upload failed: {error}"))),
            Some(Ok(_)) => Poll::Ready(Ok(())),
        }
    }

    fn read(&mut self, out: &mut [u8]) -> std::result::Result<usize, ReadError> {
        if self.cancel.is_cancelled() {
            return Err(ReadError::Abort);
        }
        if self.offset == self.data.len() || out.is_empty() {
            return Ok(0);
        }
        if self.chunk.is_empty() {
            if self.pending.is_none() {
                self.pull();
            }
            let Some(slot) = &self.pending else {
                return Err(ReadError::Abort);
            };
            let Some(result) = slot.lock().take() else {
                self.paused = true;
                return Err(ReadError::Pause);
            };
            self.pending = None;
            self.chunk = result.map_err(|_| ReadError::Abort)?.into();
        }
        let size = out.len().min(self.chunk.len());
        out[..size].copy_from_slice(&self.chunk.split_to(size));
        self.offset += size;
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_file_api::{BlobReadCompletion, BlobSource};
    use std::{ops::Range, sync::mpsc};

    #[derive(Debug)]
    struct Gate(mpsc::Sender<(Range<usize>, BlobReadCompletion)>);

    impl BlobSource for Gate {
        fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
            self.0.send((range, complete)).unwrap();
        }
    }

    #[test]
    fn upload_rewind_ignores_stale_read_and_wakes_on_error_or_cancellation() {
        let multi = curl::multi::Multi::new();
        let cancel = FetchCancelHandle::new();
        let (send, receive) = mpsc::channel();
        let data = BlobData::from_source(Arc::new(Gate(send)), CHUNK + 1);
        let request = Request::new_bytes("POST", "https://example.test/", None, Vec::new())
            .unwrap()
            .with_upload_body(Some(data.into()));
        let mut upload = Upload::new(&request, &cancel, &multi.waker());
        let next = || receive.recv_timeout(Duration::from_secs(5)).unwrap();
        let (range, first) = next();
        assert_eq!(range, 0..CHUNK);
        assert!(upload.before_start().is_pending());
        first(Ok(vec![1; CHUNK]));
        assert!(matches!(upload.before_start(), Poll::Ready(Ok(()))));
        let mut out = vec![0; CHUNK];
        assert_eq!(upload.read(&mut out[..8]).unwrap(), 8);
        assert_eq!(upload.read(&mut out).unwrap(), CHUNK - 8);
        assert!(matches!(upload.read(&mut out), Err(ReadError::Pause)));
        let (range, late) = next();
        assert_eq!(range, CHUNK..CHUNK + 1);
        assert!(matches!(upload.seek(SeekFrom::Start(0)), SeekResult::Ok));
        assert!(matches!(upload.read(&mut out), Err(ReadError::Pause)));
        let (range, current) = next();
        assert_eq!(range, 0..CHUNK);
        late(Ok(vec![42]));
        assert!(!upload.resume_read());
        current(Ok(vec![2; CHUNK]));
        assert!(upload.resume_read());
        assert_eq!(upload.read(&mut out).unwrap(), CHUNK);
        assert!(out.iter().all(|b| *b == 2));
        assert!(matches!(upload.read(&mut out), Err(ReadError::Pause)));
        drop(next());
        assert!(upload.resume_read());
        assert!(matches!(upload.read(&mut out), Err(ReadError::Abort)));

        let upload = Upload::new(&request, &cancel, &multi.waker());
        let (_, callback) = next();
        cancel.cancel();
        assert!(matches!(upload.before_start(), Poll::Ready(Err(_))));
        drop(upload);
        callback(Ok(vec![3; CHUNK]));
    }
}
