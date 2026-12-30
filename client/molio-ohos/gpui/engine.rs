//! The native engine is a separate DSO so its Rust and GPU dependencies stay private.
use serde_json::Value;
use std::{
    ffi::{c_char, c_void, CString},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
};

#[link(name = "molio_engine")]
extern "C" {
    fn molio_browser_open(path: *const c_char) -> *mut c_void;
    fn molio_browser_close(b: *mut c_void);
    fn molio_browser_send(b: *mut c_void, cmd: *const c_char) -> bool;
    fn molio_browser_state(
        b: *mut c_void,
        rev: u64,
        cb: extern "C" fn(*mut c_void, *const u8, usize),
        data: *mut c_void,
    );
    fn molio_browser_wait_frame(b: *mut c_void, gen: u64) -> u64;
    fn molio_browser_frame(
        b: *mut c_void,
        cb: extern "C" fn(*mut c_void, *const u8, u32, u32) -> bool,
        data: *mut c_void,
    ) -> bool;
}
pub struct Engine {
    ptr: *mut c_void,
    generation: Arc<AtomicU64>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Engine {
    pub fn open(path: String) -> Self {
        let path = CString::new(path).unwrap();
        let ptr = unsafe { molio_browser_open(path.as_ptr()) };
        assert!(!ptr.is_null());
        let generation = Arc::new(AtomicU64::new(0));
        let output = generation.clone();
        // wait_frame may block for 40ms. Only this thread waits, and Drop joins before closing.
        let raw = ptr as usize;
        let worker = thread::spawn(move || {
            let mut n = 0;
            while Arc::strong_count(&output) > 1 {
                n = unsafe { molio_browser_wait_frame(raw as *mut c_void, n) };
                output.store(n, Ordering::Release);
            }
        });
        Self {
            ptr,
            generation,
            worker: Some(worker),
        }
    }
    pub fn send(&self, cmd: Value) {
        let s = CString::new(cmd.to_string()).unwrap();
        if !unsafe { molio_browser_send(self.ptr, s.as_ptr()) } {
            log::warn!("command rejected: {}", cmd["type"])
        }
    }
    pub fn state(&self, rev: u64) -> Option<Value> {
        extern "C" fn read(data: *mut c_void, p: *const u8, n: usize) {
            // The callback is synchronous. Retain only owned JSON.
            unsafe {
                *data.cast::<Option<Value>>() =
                    serde_json::from_slice(std::slice::from_raw_parts(p, n)).ok()
            }
        }
        let mut state = None;
        unsafe { molio_browser_state(self.ptr, rev, read, (&raw mut state).cast()) };
        state
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub fn frame(&self) -> Option<image::RgbaImage> {
        extern "C" fn read(data: *mut c_void, p: *const u8, w: u32, h: u32) -> bool {
            // GPUI RenderImage takes BGRA. Copy before the engine unpins the frame.
            let Some(len) = (w as usize)
                .checked_mul(h as usize)
                .and_then(|v| v.checked_mul(4))
                .filter(|n| *n > 0 && *n <= isize::MAX as usize)
            else {
                return false;
            };
            unsafe {
                let buf = std::slice::from_raw_parts(p, len).to_vec();
                *data.cast::<Option<image::RgbaImage>>() = image::RgbaImage::from_raw(w, h, buf);
            }
            true
        }
        let mut frame = None;
        unsafe { molio_browser_frame(self.ptr, read, (&raw mut frame).cast()) };
        frame
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        drop(std::mem::take(&mut self.generation));
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        unsafe { molio_browser_close(self.ptr) }
    }
}
