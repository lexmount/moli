use std::{fs::File, io, path::Path};

use crate::{OpfsError, OpfsResult};

/// Flush file contents with Chromium's platform policy.
pub(crate) fn sync_file_data(file: &File) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        sync_with_apple_barrier(file)
    }
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "fuchsia"))]
    {
        file.sync_data()
    }
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_os = "fuchsia"
    )))]
    {
        file.sync_all()
    }
}

/// Synchronize name changes before proceeding to the next commit step.
pub(crate) fn sync_directory(path: &Path) -> OpfsResult<()> {
    #[cfg(target_vendor = "apple")]
    let sync = sync_with_apple_barrier;
    #[cfg(not(target_vendor = "apple"))]
    let sync = File::sync_all;
    sync_directory_with(path, sync)
}

/// Fully synchronize the directory entry for a recovery marker before writes.
pub(crate) fn sync_directory_all(path: &Path) -> OpfsResult<()> {
    sync_directory_with(path, File::sync_all)
}

fn sync_directory_with(path: &Path, sync: fn(&File) -> io::Result<()>) -> OpfsResult<()> {
    open_directory(path)
        .and_then(|directory| sync(&directory))
        .map_err(|source| OpfsError::io("sync backend directory", path, source))
}

#[cfg(not(windows))]
fn open_directory(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(windows)]
fn open_directory(path: &Path) -> io::Result<File> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(target_vendor = "apple")]
fn sync_with_apple_barrier(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let fd = file.as_raw_fd();
    // Ordering across writes matters for commits, and some filesystems only support fsync.
    // SAFETY: the File borrow keeps this descriptor open.
    retry_interrupted(|| unsafe { libc::fcntl(fd, libc::F_BARRIERFSYNC) })
        // SAFETY: the same borrowed File keeps this descriptor open for the fallback.
        .or_else(|_| retry_interrupted(|| unsafe { libc::fsync(fd) }))
}

#[cfg(target_vendor = "apple")]
fn retry_interrupted(mut sync: impl FnMut() -> libc::c_int) -> io::Result<()> {
    loop {
        if sync() == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
