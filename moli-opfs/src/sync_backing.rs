use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{OpfsError, OpfsResult, disk_io::sync_file_data};

/// One live byte store shared by every compatible sync handle for a file.
///
/// Owns the open host file or memory bytes until the last handle closes.
#[derive(Debug)]
pub(crate) struct SyncBacking {
    open_handles: usize,
    writable: bool,
    storage: SyncBackingStorage,
}

#[derive(Debug)]
enum SyncBackingStorage {
    Memory(MemoryFile),
    Disk { path: PathBuf, file: File },
}

/// The test backend has no filesystem to supply the modification time.
#[derive(Debug)]
pub(crate) struct MemoryFile {
    pub bytes: Vec<u8>,
    pub modified: SystemTime,
}

impl SyncBacking {
    pub(crate) fn attributes(&self) -> OpfsResult<(u64, SystemTime)> {
        match &self.storage {
            SyncBackingStorage::Memory(file) => Ok((file.bytes.len() as u64, file.modified)),
            SyncBackingStorage::Disk { path, file } => file
                .metadata()
                .and_then(|meta| Ok((meta.len(), meta.modified()?)))
                .map_err(|error| OpfsError::io("inspect sync backing", path, error)),
        }
    }

    pub(crate) fn memory(file: MemoryFile, writable: bool) -> Self {
        Self {
            open_handles: 1,
            writable,
            storage: SyncBackingStorage::Memory(file),
        }
    }

    pub(crate) fn disk(backing_path: PathBuf, writable: bool) -> OpfsResult<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(writable)
            .open(&backing_path)
            .map_err(|source| OpfsError::io("open sync backing file", &backing_path, source))?;
        Ok(Self {
            open_handles: 1,
            writable,
            storage: SyncBackingStorage::Disk {
                path: backing_path,
                file,
            },
        })
    }

    pub(crate) fn add_handle(&mut self, writable: bool) -> OpfsResult<()> {
        if self.writable != writable {
            return Err(OpfsError::InvalidState);
        }
        self.open_handles = self
            .open_handles
            .checked_add(1)
            .ok_or(OpfsError::InvalidState)?;
        Ok(())
    }

    /// Release one handle and report whether the backing has no remaining users.
    pub(crate) fn release_handle(&mut self) -> OpfsResult<bool> {
        self.open_handles = self
            .open_handles
            .checked_sub(1)
            .ok_or(OpfsError::InvalidState)?;
        Ok(self.open_handles == 0)
    }

    pub(crate) fn len(&self) -> OpfsResult<u64> {
        match &self.storage {
            SyncBackingStorage::Memory(file) => {
                Ok(u64::try_from(file.bytes.len()).unwrap_or(u64::MAX))
            }
            SyncBackingStorage::Disk { path, file } => file
                .metadata()
                .map(|metadata| metadata.len())
                .map_err(|source| OpfsError::io("stat sync backing file", path, source)),
        }
    }

    pub(crate) fn read(&mut self, offset: u64, length: usize) -> OpfsResult<Vec<u8>> {
        match &mut self.storage {
            SyncBackingStorage::Memory(MemoryFile { bytes, .. }) => {
                let start = usize::try_from(offset).map_err(|_| {
                    OpfsError::InvalidModification("sync read offset exceeds usize".to_owned())
                })?;
                if start >= bytes.len() {
                    return Ok(Vec::new());
                }
                let end = start.saturating_add(length).min(bytes.len());
                Ok(bytes[start..end].to_vec())
            }
            SyncBackingStorage::Disk { path, file } => {
                let file_len = file
                    .metadata()
                    .map_err(|source| OpfsError::io("stat sync backing file", &*path, source))?
                    .len();
                if offset >= file_len {
                    return Ok(Vec::new());
                }
                let requested = u64::try_from(length).unwrap_or(u64::MAX);
                let read_len =
                    usize::try_from((file_len - offset).min(requested)).map_err(|_| {
                        OpfsError::InvalidModification("sync read length exceeds usize".to_owned())
                    })?;
                let mut bytes = vec![0; read_len];
                file.seek(SeekFrom::Start(offset)).map_err(|source| {
                    OpfsError::io("seek sync backing file for read", &*path, source)
                })?;
                file.read_exact(&mut bytes)
                    .map_err(|source| OpfsError::io("read sync backing file", &*path, source))?;
                Ok(bytes)
            }
        }
    }

    pub(crate) fn read_all(&mut self) -> OpfsResult<Vec<u8>> {
        let len = self.len()?;
        let len = usize::try_from(len).map_err(|_| {
            OpfsError::InvalidModification("sync backing size exceeds usize".to_owned())
        })?;
        self.read(0, len)
    }

    pub(crate) fn write_all(&mut self, offset: u64, data: &[u8]) -> OpfsResult<()> {
        if !self.writable {
            return Err(OpfsError::InvalidState);
        }
        match &mut self.storage {
            SyncBackingStorage::Memory(MemoryFile { bytes, modified }) => {
                let start = usize::try_from(offset).map_err(|_| {
                    OpfsError::InvalidModification("sync write offset exceeds usize".to_owned())
                })?;
                let end = start.checked_add(data.len()).ok_or_else(|| {
                    OpfsError::InvalidModification("sync write length overflow".to_owned())
                })?;
                if !data.is_empty() && bytes.len() < end {
                    bytes.resize(end, 0);
                }
                if !data.is_empty() {
                    bytes[start..end].copy_from_slice(data);
                    *modified = SystemTime::now();
                }
                Ok(())
            }
            SyncBackingStorage::Disk { path, file } => {
                file.seek(SeekFrom::Start(offset)).map_err(|source| {
                    OpfsError::io("seek sync backing file for write", &*path, source)
                })?;
                write_all_sync_backing_file(file, path, data)
            }
        }
    }

    pub(crate) fn truncate(&mut self, size: u64) -> OpfsResult<()> {
        if !self.writable {
            return Err(OpfsError::InvalidState);
        }
        match &mut self.storage {
            SyncBackingStorage::Memory(MemoryFile { bytes, modified }) => {
                let size = usize::try_from(size).map_err(|_| {
                    OpfsError::InvalidModification("sync truncate size exceeds usize".to_owned())
                })?;
                bytes.resize(size, 0);
                *modified = SystemTime::now();
                Ok(())
            }
            SyncBackingStorage::Disk { path, file } => file
                .set_len(size)
                .map_err(|source| OpfsError::io("truncate sync backing file", &*path, source)),
        }
    }

    pub(crate) fn flush(&mut self) -> OpfsResult<()> {
        match &mut self.storage {
            SyncBackingStorage::Memory(_) => Ok(()),
            SyncBackingStorage::Disk { path, file } => sync_file_data(file)
                .map_err(|source| OpfsError::io("flush sync backing file", &*path, source)),
        }
    }

    pub(crate) fn finish(self) -> Option<MemoryFile> {
        match self.storage {
            SyncBackingStorage::Memory(file) => Some(file),
            SyncBackingStorage::Disk { .. } => None,
        }
    }
}

fn write_all_sync_backing_file(
    writer: &mut impl Write,
    path: &Path,
    data: &[u8],
) -> OpfsResult<()> {
    writer
        .write_all(data)
        .map_err(|source| OpfsError::io("write sync backing file", path, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct ShortWriter {
        bytes: Vec<u8>,
        calls: usize,
    }

    impl Write for ShortWriter {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.calls += 1;
            let written = data.len().min(2);
            self.bytes.extend_from_slice(&data[..written]);
            Ok(written)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn sync_backing_write_retries_short_writes_until_all_bytes_are_written() {
        let mut writer = ShortWriter::default();
        let data = b"complete sync access handle write";

        write_all_sync_backing_file(&mut writer, Path::new("synthetic-sync-backing"), data)
            .expect("short writes should be retried");

        assert_eq!(writer.bytes, data);
        assert!(writer.calls > 1, "fixture must exercise a short write");
    }
}
