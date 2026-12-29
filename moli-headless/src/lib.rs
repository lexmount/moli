//! Single-use embedded browser renders. The public contract lives in
//! include/moli_headless.h. Only owned response data crosses the worker boundary.

use std::{
    ffi::{CStr, c_char},
    mem::offset_of,
    path::PathBuf,
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use moli_core::runtime::{
    Browser, BrowserConfig, FetchDeadline, FetchReadinessTimeout, FetchedDocument,
    RawDocumentFetchPolicy, RenderedDomWaitUntil,
};
use moli_fetch::Request;
use tokio::sync::Notify;

mod cdp;

const OK: i32 = 0;
const INVALID_ARGUMENT: i32 = 1;
const ALREADY_STARTED: i32 = 2;
const CANCELLED: i32 = 3;
const TIMEOUT: i32 = 4;
const NAVIGATION_ERROR: i32 = 5;
const SELECTOR_ERROR: i32 = 6;
const ENGINE_ERROR: i32 = 7;
const UNSUPPORTED_REQUEST_SIZE: i32 = 8;
const SCRIPT_ERROR: i32 = 9;

#[repr(C)]
#[derive(Default)]
pub struct MoliHeadlessRequest {
    pub url: *const c_char,
    pub wait_selector: *const c_char,
    pub temporary_root: *const c_char,
    pub ca_bundle: *const c_char,
    pub timeout_ms: u32,
    pub javascript: *const c_char,
}

impl MoliHeadlessRequest {
    // Keep published sizes here as the request grows. The latest full layout
    // is always accepted, but a prefix must never split a pointer or integer.
    const PREFIX_SIZES: &[usize] = &[
        offset_of!(Self, wait_selector),
        offset_of!(Self, temporary_root),
        offset_of!(Self, ca_bundle),
        offset_of!(Self, timeout_ms),
        offset_of!(Self, javascript),
    ];

    unsafe fn read_prefix(request: *const Self, size: usize) -> Result<Self, Failure> {
        if request.is_null() {
            return Err(Failure(INVALID_ARGUMENT, "missing request".into()));
        }
        if size > size_of::<Self>() {
            return Err(Failure(
                UNSUPPORTED_REQUEST_SIZE,
                "request is newer than this library".into(),
            ));
        }
        if size != size_of::<Self>() && !Self::PREFIX_SIZES.contains(&size) {
            return Err(Failure(INVALID_ARGUMENT, "invalid request size".into()));
        }
        let mut local = Self::default();
        // SAFETY: the caller provides this many bytes of the C prefix.
        // Do not form a reference to a full struct in the caller's storage.
        unsafe {
            ptr::copy_nonoverlapping(request.cast::<u8>(), ptr::from_mut(&mut local).cast(), size);
        }
        Ok(local)
    }
}

#[derive(Default)]
#[repr(C)]
pub struct MoliHeadlessBytes {
    pub data: *const u8,
    pub len: usize,
}

impl From<&[u8]> for MoliHeadlessBytes {
    fn from(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

#[derive(Default)]
#[repr(C)]
pub struct MoliHeadlessResponse {
    pub html: MoliHeadlessBytes,
    pub final_url: MoliHeadlessBytes,
    pub error: MoliHeadlessBytes,
    pub header_count: usize,
    pub http_status: u16,
}

#[derive(Default)]
#[repr(C)]
pub struct MoliHeadlessHeader {
    pub name: MoliHeadlessBytes,
    pub value: MoliHeadlessBytes,
}

fn temporary_profile(parent: Option<PathBuf>) -> std::io::Result<Option<tempfile::TempDir>> {
    parent
        .map(|parent| {
            let mut builder = tempfile::Builder::new();
            builder.prefix("moli-headless-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            builder.tempdir_in(parent)
        })
        .transpose()
}

struct Snapshot {
    html: String,
    url: String,
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
}

#[derive(Debug)]
struct Failure(i32, String);

impl Failure {
    fn engine(error: impl std::fmt::Display) -> Self {
        Self(ENGINE_ERROR, format!("{error:#}"))
    }

    fn from_page(code: i32, error: anyhow::Error) -> Self {
        let code = if error.is::<FetchReadinessTimeout>() {
            TIMEOUT
        } else {
            code
        };
        Self(code, format!("{error:#}"))
    }
}

type Outcome = Result<Snapshot, Failure>;

#[derive(Default)]
pub struct MoliHeadless {
    started: AtomicBool,
    cancel: Notify,
    result: OnceLock<Outcome>,
}

struct Options {
    request: Request,
    selector: Option<String>,
    javascript: Option<String>,
    profile_parent: Option<PathBuf>,
    ca_bundle: Option<PathBuf>,
    timeout: Duration,
}

impl Options {
    unsafe fn parse(raw: &MoliHeadlessRequest) -> Result<Self, Failure> {
        let read = |s: *const c_char| {
            if s.is_null() {
                return Ok(None);
            }
            // SAFETY: render requires each non-null input to be a live C string.
            unsafe { CStr::from_ptr(s) }
                .to_str()
                .map(Some)
                .map_err(|_| Failure(INVALID_ARGUMENT, "expected UTF-8".into()))
        };
        let request = Request::get(read(raw.url)?.unwrap_or_default())
            .map_err(|e| Failure(INVALID_ARGUMENT, e.to_string()))?;
        if !matches!(request.url.scheme(), "http" | "https") {
            return Err(Failure(
                INVALID_ARGUMENT,
                "expected an HTTP or HTTPS URL".into(),
            ));
        }
        Ok(Self {
            request,
            selector: read(raw.wait_selector)?.map(str::to_owned),
            javascript: read(raw.javascript)?.map(str::to_owned),
            profile_parent: read(raw.temporary_root)?.map(PathBuf::from),
            ca_bundle: read(raw.ca_bundle)?.map(PathBuf::from),
            timeout: match raw.timeout_ms {
                0 => Duration::from_secs(30),
                n => Duration::from_millis(n.into()),
            },
        })
    }

    async fn load(self, deadline: FetchDeadline) -> Outcome {
        // Keep the guard outside the Browser so teardown releases the profile
        // lock before cleanup, including cancellation and early errors.
        let profile = temporary_profile(self.profile_parent).map_err(Failure::engine)?;
        let mut config = BrowserConfig::default();
        config.set_profile_dir(
            profile
                .as_ref()
                .map(|directory| directory.path().to_owned()),
        );
        config
            .fetch_mut()
            .set_tls_credentials(self.ca_bundle, None, None, None);
        let browser = Browser::new(config).map_err(Failure::engine)?;
        let (document, _) = browser
            .fetch_request_document_allow_http_error_with_wait_until_deadline(
                self.request,
                RenderedDomWaitUntil::Load,
                deadline,
                RawDocumentFetchPolicy::RequirePage,
            )
            .await
            .map_err(|e| Failure::from_page(NAVIGATION_ERROR, e))?;
        let FetchedDocument::Page(mut page) = document else {
            return Err(Failure(NAVIGATION_ERROR, "response is not a page".into()));
        };
        if matches!(page.status(), 204 | 205) {
            return Err(Failure(NAVIGATION_ERROR, "response has no document".into()));
        }
        if let Some(selector) = self.selector {
            browser
                .wait_for_selector_with_deadline(&mut page, &selector, deadline)
                .await
                .map_err(|e| Failure::from_page(SELECTOR_ERROR, e))?;
        }
        if let Some(script) = self.javascript {
            if browser.config().layout_policy() == moli_core::LayoutPolicy::Lazy {
                page.publish_layout_async().await.map_err(Failure::engine)?;
            }
            let result = page
                .evaluate_runtime_expression_with_await_async(&script, true)
                .await
                .map_err(|error| Failure::from_page(SCRIPT_ERROR, error))?;
            if let Some(exception) = result.get("exception").and_then(|value| value.as_str()) {
                return Err(Failure(SCRIPT_ERROR, exception.to_owned()));
            }
        }
        let html = page.serialize_html_async().await.map_err(Failure::engine)?;
        let snapshot = Snapshot {
            html,
            url: page.final_url().to_string(),
            status: page.status(),
            headers: page.headers().to_vec(),
        };
        page.close_async().await.map_err(Failure::engine)?;
        Ok(snapshot)
    }

    fn run(self, cancel: &Notify) -> Outcome {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(Failure::engine)?;
        runtime.block_on(async {
            let deadline = FetchDeadline::new(self.timeout).map_err(Failure::engine)?;
            // One waiter. notify_one also remembers a cancellation before the
            // first poll. Dropping load tears down the page and its Browser.
            tokio::select! {
                biased;
                _ = cancel.notified() => Err(Failure(CANCELLED, "render cancelled".into())),
                _ = tokio::time::sleep(deadline.remaining()) => Err(Failure(TIMEOUT, "render timed out".into())),
                result = self.load(deadline) => result,
            }
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn moli_headless_abi_version() -> u32 {
    2
}

#[unsafe(no_mangle)]
pub extern "C" fn moli_headless_create() -> *mut MoliHeadless {
    Box::into_raw(Box::default())
}

/// # Safety
/// Keep the job and the supplied request prefix alive and unmodified through
/// the call. A non-null request must provide request_size bytes. Each non-null
/// string in that prefix must remain a valid C string. Cancellation may run
/// concurrently.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moli_headless_render(
    job: Option<&MoliHeadless>,
    request: *const MoliHeadlessRequest,
    request_size: usize,
) -> i32 {
    let Some(job) = job else {
        return INVALID_ARGUMENT;
    };
    if job.started.swap(true, Ordering::Relaxed) {
        return ALREADY_STARTED;
    }
    let result = unsafe { MoliHeadlessRequest::read_prefix(request, request_size) }
        .and_then(|raw| unsafe { Options::parse(&raw) })
        .and_then(|options| {
            // Mobile callbacks can have small stacks and embedders may already
            // be inside another runtime. Join before returning to the caller.
            thread::scope(|scope| {
                thread::Builder::new()
                    .name("moli-headless".into())
                    .stack_size(8 * 1024 * 1024)
                    .spawn_scoped(scope, move || options.run(&job.cancel))
                    .map_err(Failure::engine)?
                    .join()
                    .unwrap_or_else(|_| Err(Failure::engine("render thread panicked")))
            })
        });
    let code = result.as_ref().err().map_or(OK, |e| e.0);
    let _ = job.result.set(result);
    code
}

#[unsafe(no_mangle)]
pub extern "C" fn moli_headless_cancel(job: Option<&MoliHeadless>) {
    if let Some(job) = job {
        job.cancel.notify_one();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn moli_headless_response(job: Option<&MoliHeadless>) -> MoliHeadlessResponse {
    match job.and_then(|job| job.result.get()) {
        Some(Ok(page)) => MoliHeadlessResponse {
            html: page.html.as_bytes().into(),
            final_url: page.url.as_bytes().into(),
            header_count: page.headers.len(),
            http_status: page.status,
            ..Default::default()
        },
        Some(Err(error)) => MoliHeadlessResponse {
            error: error.1.as_bytes().into(),
            ..Default::default()
        },
        None => MoliHeadlessResponse::default(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn moli_headless_header(
    job: Option<&MoliHeadless>,
    index: usize,
) -> MoliHeadlessHeader {
    job.and_then(|job| job.result.get()?.as_ref().ok()?.headers.get(index))
        .map(|(name, value)| MoliHeadlessHeader {
            name: name.as_bytes().into(),
            value: value.as_slice().into(),
        })
        .unwrap_or_default()
}

/// # Safety
/// Pass NULL or the result of create exactly once after all other calls and
/// reads of the job's borrowed buffers have finished.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moli_headless_destroy(job: *mut MoliHeadless) {
    if !job.is_null() {
        drop(unsafe { Box::from_raw(job) });
    }
}

/// # Safety
/// Called by Android with the process JavaVM when the app loads this library.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(
    vm: *mut std::ffi::c_void,
    _reserved: *mut std::ffi::c_void,
) -> i32 {
    // SAFETY: the Android VM outlives the embedded browser and its workers.
    unsafe { moli_fetch::CurlTlsConfig::register_android_vm(vm) }
}

#[cfg(test)]
mod tests;
