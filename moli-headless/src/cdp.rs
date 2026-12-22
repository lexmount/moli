//! One browser-level CDP frontend per opaque C handle. Neither side needs
//! a socket, a foreign callback, or a runtime on the caller's thread.

use std::{
    ffi::{CStr, c_char},
    path::PathBuf,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use bytes::Bytes;
use flume::{Receiver, RecvTimeoutError, SendTimeoutError, Sender};
use futures_util::{StreamExt, stream};
use moli_core::runtime::{
    BrowserConfig, NavigationRuntimeConfig, storage_partition::StoragePartitionState,
};
use moli_protocol_server::{
    BrowserInstanceControl, InstanceCommand, ProtocolServer, ServerConfig,
    protocol_server::MAX_INBOUND_MESSAGE_BYTES,
};

use parking_lot::Mutex;

use super::{ENGINE_ERROR, INVALID_ARGUMENT, MoliHeadlessBytes, OK, TIMEOUT, temporary_profile};

const CLOSED: i32 = 100;

pub struct MoliCdp {
    commands: Sender<String>,
    messages: Receiver<Bytes>,
    last_message: Mutex<Bytes>,
    control: BrowserInstanceControl,
    closed: AtomicBool,
    worker: JoinHandle<anyhow::Result<()>>,
}

impl MoliCdp {
    fn start(parent: Option<PathBuf>, ca: Option<PathBuf>) -> Option<Self> {
        // Keep only one extra frame in each direction. The protocol writer
        // already limits pending output by byte size and message count.
        let (commands, input) = flume::bounded::<String>(1);
        let (output, messages) = flume::bounded(1);
        let (ready, started) = flume::bounded(1);
        let control = BrowserInstanceControl::new();
        let worker_control = control.clone();
        let worker = thread::Builder::new()
            .name("moli-cdp".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let profile = temporary_profile(parent)?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                runtime.block_on(async move {
                    let mut config = BrowserConfig::default();
                    config.set_profile_dir(profile.as_ref().map(|dir| dir.path().to_owned()));
                    config.fetch_mut().set_tls_credentials(ca, None, None, None);
                    let storage = StoragePartitionState::open(config.profile_dir())?;
                    let server = ProtocolServer::new_with_storage_partition_and_runtime_config(
                        ServerConfig::default(),
                        Arc::new(storage),
                        NavigationRuntimeConfig::from(&config),
                    );
                    // The stream is first polled after the browser frontend
                    // attaches. Startup failure drops the sender instead.
                    let input = stream::once(async move {
                        let _ = ready.send(());
                        input.into_stream().map(Ok)
                    })
                    .flatten();
                    server
                        .serve_cdp_messages(input, output.into_sink(), worker_control)
                        .await
                })
            })
            .ok()?;
        if started.recv().is_err() {
            let _ = worker.join();
            return None;
        }
        Some(Self {
            commands,
            messages,
            last_message: Mutex::default(),
            control,
            closed: AtomicBool::new(false),
            worker,
        })
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.control.request(InstanceCommand::Shutdown);
    }
}

/// # Safety
/// Non-null paths must be readable NUL-terminated strings until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moli_cdp_create(
    temporary_root: *const c_char,
    ca_bundle: *const c_char,
) -> *mut MoliCdp {
    let path = |p: *const c_char| {
        if p.is_null() {
            return Ok(None);
        }
        // SAFETY: both paths are covered by the caller's contract.
        unsafe { CStr::from_ptr(p) }
            .to_str()
            .map(|s| Some(PathBuf::from(s)))
    };
    let (Ok(parent), Ok(ca)) = (path(temporary_root), path(ca_bundle)) else {
        return ptr::null_mut();
    };
    MoliCdp::start(parent, ca).map_or(ptr::null_mut(), |s| Box::into_raw(Box::new(s)))
}

/// # Safety
/// Keep the session live and data readable for len bytes until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moli_cdp_send(
    session: Option<&MoliCdp>,
    data: *const u8,
    len: usize,
    timeout_ms: u32,
) -> i32 {
    let Some(session) = session else {
        return INVALID_ARGUMENT;
    };
    if data.is_null() || len == 0 || len > MAX_INBOUND_MESSAGE_BYTES {
        return INVALID_ARGUMENT;
    }
    if session.closed.load(Ordering::Acquire) {
        return CLOSED;
    }
    // SAFETY: caller provides len readable bytes. The cap fits in isize.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return INVALID_ARGUMENT;
    };
    match session
        .commands
        .send_timeout(text.to_owned(), Duration::from_millis(timeout_ms.into()))
    {
        Ok(()) => OK,
        Err(SendTimeoutError::Disconnected(_)) => CLOSED,
        Err(SendTimeoutError::Timeout(_)) => TIMEOUT,
    }
}

/// # Safety
/// Keep the session live and output writable until the call returns. Only one
/// reader may receive and use the borrowed message at a time.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moli_cdp_receive(
    session: Option<&MoliCdp>,
    message: *mut MoliHeadlessBytes,
    timeout_ms: u32,
) -> i32 {
    if message.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: the C output may be uninitialized on entry.
    unsafe { message.write(MoliHeadlessBytes::default()) };
    let Some(session) = session else {
        return INVALID_ARGUMENT;
    };
    if session.closed.load(Ordering::Acquire) {
        return CLOSED;
    }
    match session
        .messages
        .recv_timeout(Duration::from_millis(timeout_ms.into()))
    {
        Ok(text) => {
            let mut last = session.last_message.lock();
            *last = text;
            // SAFETY: the session keeps the buffer until the next receive.
            unsafe { message.write(last.as_ref().into()) };
            OK
        }
        Err(RecvTimeoutError::Disconnected) => CLOSED,
        Err(RecvTimeoutError::Timeout) => TIMEOUT,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn moli_cdp_close(session: Option<&MoliCdp>) {
    if let Some(session) = session {
        session.close();
    }
}

/// # Safety
/// Pass NULL or the result of create exactly once after all other calls and
/// reads of the session's borrowed buffers have finished.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moli_cdp_destroy(session: *mut MoliCdp) -> i32 {
    if session.is_null() {
        return OK;
    }
    // SAFETY: destroy takes exclusive ownership back from the caller.
    let session = unsafe { Box::from_raw(session) };
    session.close();
    match session.worker.join() {
        Ok(Ok(())) => OK,
        _ => ENGINE_ERROR,
    }
}

#[cfg(test)]
mod tests;
