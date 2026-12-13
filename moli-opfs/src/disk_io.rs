use std::{
    fs::{self, File},
    io,
    path::Path,
};

/// Create private contents and staging directories only on the first write.
pub(crate) fn with_payload_directory<T>(
    path: &Path,
    create: impl Fn() -> io::Result<T>,
) -> io::Result<T> {
    match create() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path.parent().expect("OPFS file has a bucket directory"))?;
            create()
        }
        result => result,
    }
}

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
