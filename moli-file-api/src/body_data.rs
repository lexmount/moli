//! Byte backing shared by browser body captures and Blob consumers.
use std::{
    fs::File,
    future::Future,
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    sync::{Arc, OnceLock},
};

use bytes::Bytes;
use moli_disk_pool::{DiskData, DiskPool};

use crate::{BlobData, BlobReadCompletion, BlobSource};

pub const DEFAULT_BODY_MEMORY_LIMIT: usize = 1024 * 1024;

/// Body captures without a partition disk pool share one anonymous file.
pub fn shared_body_disk_pool() -> Option<DiskPool> {
    static POOL: OnceLock<Option<DiskPool>> = OnceLock::new();
    POOL.get_or_init(|| DiskPool::new(None).ok()).clone()
}

#[derive(Clone, Debug)]
pub struct BodyData(Arc<BodyStorage>);

#[derive(Debug)]
enum BodyStorage {
    Memory {
        bytes: Bytes,
        retained: usize,
        blob: OnceLock<BlobData>,
    },
    File {
        file: parking_lot::Mutex<File>,
        len: usize,
    },
    Disk {
        chunks: Vec<DiskData>,
        tail: Box<[u8]>,
        len: usize,
    },
}

impl From<Vec<u8>> for BodyData {
    fn from(bytes: Vec<u8>) -> Self {
        let retained = bytes.capacity();
        Self(Arc::new(BodyStorage::Memory {
            bytes: bytes.into(),
            retained,
            blob: OnceLock::new(),
        }))
    }
}

impl From<Bytes> for BodyData {
    fn from(bytes: Bytes) -> Self {
        let retained = bytes.len();
        Self(Arc::new(BodyStorage::Memory {
            bytes,
            retained,
            blob: OnceLock::new(),
        }))
    }
}

impl BodyData {
    /// Store a resident range in one immutable extent without allocating a
    /// second copy or leaving a small tail resident for each attachment.
    pub(crate) fn offload(bytes: &[u8]) -> io::Result<Self> {
        let pool = DiskPool::shared_temporary()?;
        let extent = pool
            .store(bytes)?
            .ok_or_else(|| io::Error::other("Blob disk pool is full"))?;
        #[cfg(feature = "test-support")]
        OFFLOADED_BYTES.fetch_add(bytes.len(), std::sync::atomic::Ordering::Relaxed);
        Ok(Self(Arc::new(BodyStorage::Disk {
            chunks: vec![extent],
            tail: Box::default(),
            len: bytes.len(),
        })))
    }

    /// Keep a read-only cache entry valid even after it has been evicted.
    pub fn from_file(file: File) -> io::Result<Self> {
        let len = file
            .metadata()?
            .len()
            .try_into()
            .map_err(|_| io::Error::other("body exceeds addressable size"))?;
        Ok(Self(Arc::new(BodyStorage::File {
            file: parking_lot::Mutex::new(file),
            len,
        })))
    }

    pub fn len(&self) -> usize {
        match self.0.as_ref() {
            BodyStorage::Memory { bytes, .. } => bytes.len(),
            BodyStorage::Disk { len, .. } | BodyStorage::File { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn retained_size_bytes(&self) -> usize {
        match self.0.as_ref() {
            BodyStorage::Memory { retained, .. } => *retained,
            BodyStorage::Disk { len, .. } | BodyStorage::File { len, .. } => *len,
        }
    }

    pub fn retained_memory_bytes(&self) -> usize {
        match self.0.as_ref() {
            BodyStorage::Memory { retained, .. } => *retained,
            BodyStorage::File { .. } => 0,
            BodyStorage::Disk { chunks, tail, .. } => {
                chunks.capacity() * std::mem::size_of::<DiskData>() + tail.len()
            }
        }
    }

    pub fn bytes(&self) -> Option<&Bytes> {
        match self.0.as_ref() {
            BodyStorage::Memory { bytes, .. } => Some(bytes),
            BodyStorage::Disk { .. } | BodyStorage::File { .. } => None,
        }
    }

    pub fn same_storage(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn read_range(&self, offset: usize, limit: usize) -> io::Result<Vec<u8>> {
        let count = limit.min(self.len().saturating_sub(offset));
        if count == 0 {
            return Ok(Vec::new());
        }
        match self.0.as_ref() {
            BodyStorage::Memory { bytes, .. } => Ok(bytes[offset..offset + count].to_vec()),
            BodyStorage::File { file, .. } => {
                let mut bytes = vec![0; count];
                let mut file = file.lock();
                file.seek(SeekFrom::Start(offset as u64))?;
                file.read_exact(&mut bytes)?;
                Ok(bytes)
            }
            BodyStorage::Disk { chunks, tail, .. } => {
                read_pooled_range(chunks, tail, offset, count)
            }
        }
    }

    /// Reuse an exclusively owned in-memory buffer when the complete body is taken.
    pub fn into_range(self, offset: usize) -> io::Result<Vec<u8>> {
        match Arc::try_unwrap(self.0) {
            Ok(BodyStorage::Memory { bytes, .. }) if offset == 0 => Ok(bytes.into()),
            Ok(storage) => Self(Arc::new(storage)).read_range(offset, usize::MAX),
            Err(storage) => Self(storage).read_range(offset, usize::MAX),
        }
    }

    pub fn write_to<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        match self.0.as_ref() {
            BodyStorage::Memory { bytes, .. } => writer.write_all(bytes),
            BodyStorage::File { len, .. } => {
                let mut offset = 0;
                while offset < *len {
                    let bytes = self.read_range(offset, 64 * 1024)?;
                    writer.write_all(&bytes)?;
                    offset += bytes.len();
                }
                Ok(())
            }
            BodyStorage::Disk { chunks, tail, .. } => {
                for chunk in chunks {
                    chunk.write_to(writer)?;
                }
                writer.write_all(tail)
            }
        }
    }

    pub fn blob(&self) -> BlobData {
        match self.0.as_ref() {
            // Store the view alongside the original allocation. A prefix,
            // response clone or repeated conversion shares its reservation
            // and any pending spill. Never cache a source pointing to self.
            BodyStorage::Memory {
                bytes,
                retained,
                blob,
            } => blob
                .get_or_init(|| BlobData::from_memory(bytes.clone(), *retained))
                .clone(),
            _ => BlobData::from_source(Arc::new(self.clone()), self.len()),
        }
    }
}

#[cfg(feature = "test-support")]
static OFFLOADED_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "test-support")]
pub fn offloaded_bytes_for_test() -> usize {
    OFFLOADED_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

impl BlobSource for BodyData {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        let source = self.clone();
        read_body_on_worker(move || complete(source.read_range(range.start, range.len())));
    }
}

/// Storage-backed readers also run on Worker threads without a Tokio context.
pub fn read_body_on_worker(work: impl FnOnce() + Send + 'static) {
    drop(body_read_runtime().spawn_blocking(work));
}

/// Run a storage-backed body producer without occupying a disk worker while
/// the consumer is applying backpressure.
pub fn spawn_body_read_task(work: impl Future<Output = ()> + Send + 'static) {
    drop(body_read_runtime().spawn(work));
}

fn body_read_runtime() -> tokio::runtime::Handle {
    tokio::runtime::Handle::try_current().unwrap_or_else(|_| shared_runtime().handle().clone())
}

/// A Blob can outlive the caller's runtime, including its shutdown tasks.
pub fn run_on_shared_body_worker(work: impl FnOnce() + Send + 'static) {
    drop(shared_runtime().spawn_blocking(work));
}

fn shared_runtime() -> &'static tokio::runtime::Runtime {
    static EXECUTOR: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    EXECUTOR.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(3)
            .thread_name("moli-body-read")
            .build()
            .expect("create shared body reader")
    })
}

#[derive(Debug)]
pub struct BodyDataWriter {
    memory_limit: usize,
    len: usize,
    memory: Vec<u8>,
    disk_pool: Option<DiskPool>,
    disk_chunks: Vec<DiskData>,
    disk_write_failed: bool,
}

impl BodyDataWriter {
    pub fn new(memory_limit: usize, disk_pool: Option<DiskPool>) -> Self {
        Self {
            memory_limit,
            len: 0,
            memory: Vec::new(),
            disk_pool,
            disk_chunks: Vec::new(),
            disk_write_failed: false,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn will_use_disk(&self, bytes: usize) -> bool {
        !self.disk_write_failed
            && self.disk_pool.is_some()
            && (!self.disk_chunks.is_empty() || self.len.saturating_add(bytes) > self.memory_limit)
    }

    pub fn will_flush_chunk(&self, bytes: usize) -> bool {
        self.will_use_disk(bytes)
            && self.memory.len().saturating_add(bytes) >= self.memory_limit.max(1)
    }

    pub fn read_range(&self, offset: usize, limit: usize) -> io::Result<Vec<u8>> {
        let count = limit.min(self.len.saturating_sub(offset));
        if count == 0 {
            return Ok(Vec::new());
        }
        read_pooled_range(&self.disk_chunks, &self.memory, offset, count)
    }

    pub fn append_or_buffer(&mut self, mut bytes: &[u8]) {
        if self.try_append(bytes).is_ok() {
            return;
        }
        // Capture is best-effort. Keep every extent that still fits before
        // retaining the unwritten remainder in memory.
        self.len = self.len.saturating_add(bytes.len());
        let chunk_size = self.memory_limit.max(1);
        while !bytes.is_empty() {
            let count = (chunk_size - self.memory.len()).min(bytes.len());
            self.memory.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.memory.len() == chunk_size && !self.flush_memory_to_disk() {
                self.disk_write_failed = true;
                self.memory.extend_from_slice(bytes);
                break;
            }
        }
    }

    pub fn try_append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let length = self
            .len
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("body length overflow"))?;
        if !self.will_use_disk(bytes.len()) {
            self.memory.extend_from_slice(bytes);
            self.len = length;
            return Ok(());
        }

        let pool = self.disk_pool.as_ref().expect("disk pool selected");
        let store = |bytes: &[u8]| {
            pool.store(bytes)?
                .ok_or_else(|| io::Error::other("body storage has no available disk space"))
        };
        let chunk_size = self.memory_limit.max(1);
        let mut staged = Vec::new();
        let mut remaining = bytes;
        if !self.memory.is_empty() {
            let count = chunk_size - self.memory.len();
            if remaining.len() < count {
                self.memory.extend_from_slice(remaining);
                self.len = length;
                return Ok(());
            }
            let mut first = Vec::with_capacity(chunk_size);
            first.extend_from_slice(&self.memory);
            first.extend_from_slice(&remaining[..count]);
            remaining = &remaining[count..];
            staged.push(store(&first)?);
        }
        let disk_chunk_size = chunk_size.max(DEFAULT_BODY_MEMORY_LIMIT);
        let tail = remaining.len() % chunk_size;
        let disk_len = remaining.len() - tail;
        for chunk in remaining[..disk_len].chunks(disk_chunk_size) {
            staged.push(store(chunk)?);
        }
        self.disk_chunks.extend(staged);
        self.memory.clear();
        self.memory.extend_from_slice(&remaining[disk_len..]);
        self.len = length;
        Ok(())
    }

    pub fn finish_in_place(&mut self) -> BodyData {
        let next = Self::new(self.memory_limit, self.disk_pool.clone());
        std::mem::replace(self, next).finish()
    }

    pub fn finish(self) -> BodyData {
        self.finish_inner(true)
    }

    pub fn finish_with_buffered_tail(self) -> BodyData {
        self.finish_inner(false)
    }

    fn finish_inner(mut self, flush_tail: bool) -> BodyData {
        if self.disk_chunks.is_empty() {
            return self.memory.into();
        }
        if flush_tail && !self.disk_write_failed {
            let _ = self.flush_memory_to_disk();
        }
        BodyData(Arc::new(BodyStorage::Disk {
            chunks: self.disk_chunks,
            tail: self.memory.into_boxed_slice(),
            len: self.len,
        }))
    }

    fn flush_memory_to_disk(&mut self) -> bool {
        if self.memory.is_empty() {
            return true;
        }
        let Some(pool) = &self.disk_pool else {
            return false;
        };
        let Ok(Some(chunk)) = pool.store(&self.memory) else {
            return false;
        };
        self.disk_chunks.push(chunk);
        self.memory.clear();
        true
    }
}

fn read_pooled_range(
    chunks: &[DiskData],
    tail: &[u8],
    mut offset: usize,
    count: usize,
) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; count];
    let mut buffer = bytes.as_mut_slice();
    for chunk in chunks {
        if offset >= chunk.len() {
            offset -= chunk.len();
            continue;
        }
        let len = buffer.len().min(chunk.len() - offset);
        let (target, remaining) = buffer.split_at_mut(len);
        chunk.read_exact_at(offset, target)?;
        buffer = remaining;
        if buffer.is_empty() {
            return Ok(bytes);
        }
        offset = 0;
    }
    let remaining = tail
        .get(offset..offset.saturating_add(buffer.len()))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "body ended before its recorded length",
            )
        })?;
    buffer.copy_from_slice(remaining);
    Ok(bytes)
}
