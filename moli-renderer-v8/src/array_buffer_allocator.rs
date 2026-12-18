//! Fallible ArrayBuffer backing-store allocator.
//!
//! The prebuilt pointer-compressed rusty_v8 archives ship the PartitionAlloc
//! shim, which replaces the process allocator and terminates the process when
//! an allocation cannot be satisfied. A page asking for an enormous TypedArray
//! would therefore crash the whole browser instead of raising a `RangeError`.
//!
//! This allocator routes large backing stores through anonymous `mmap` so that
//! a failed allocation returns null and V8 turns it into an exception, and it
//! hands those mappings back to the OS as soon as V8 frees the backing store.
//! Small allocations keep using `calloc`/`malloc`.
//!
//! V8's non-sandbox default allocator goes through the process allocator.
//! The PartitionAlloc giga allocation option used by d8 belongs to its
//! sandbox allocator and is unavailable through the rusty_v8 embedder API.

#[cfg(unix)]
use std::ffi::c_void;

#[cfg(unix)]
const MMAP_THRESHOLD: usize = 1 << 20;

#[cfg(unix)]
struct FallibleAllocator;

#[cfg(unix)]
static FALLIBLE_ALLOCATOR: FallibleAllocator = FallibleAllocator;

/// The isolate create-params allocator used by every renderer agent isolate.
pub fn fallible_allocator() -> v8::UniqueRef<v8::Allocator> {
    #[cfg(unix)]
    {
        static VTABLE: v8::RustAllocatorVtable<FallibleAllocator> = v8::RustAllocatorVtable {
            allocate,
            allocate_uninitialized,
            free,
            drop: drop_handle,
        };
        // SAFETY: `FALLIBLE_ALLOCATOR` is a valid `&'static FallibleAllocator`
        // matching `VTABLE` for the lifetime of every backing store. The
        // vtable callbacks never call back into V8.
        unsafe { v8::new_rust_allocator(&FALLIBLE_ALLOCATOR, &VTABLE) }
    }
    #[cfg(not(unix))]
    {
        v8::new_default_allocator()
    }
}

#[cfg(unix)]
unsafe extern "C" fn allocate(_: &FallibleAllocator, length: usize) -> *mut c_void {
    if length >= MMAP_THRESHOLD {
        // Anonymous mappings are zero-filled by the kernel.
        large_mapping(length)
    } else if length == 0 {
        // V8 normally short-circuits zero-length buffers before calling the
        // allocator; keep the free() pairing valid if it ever does not.
        unsafe { libc::malloc(1) }
    } else {
        unsafe { libc::calloc(length, 1) }
    }
}

#[cfg(unix)]
unsafe extern "C" fn allocate_uninitialized(_: &FallibleAllocator, length: usize) -> *mut c_void {
    if length >= MMAP_THRESHOLD {
        large_mapping(length)
    } else {
        // malloc(1) keeps the zero-length pairing valid without trusting a
        // zero-requested allocation to return a unique non-null pointer.
        unsafe { libc::malloc(length.max(1)) }
    }
}

#[cfg(unix)]
extern "C" fn drop_handle(_: *const FallibleAllocator) {}

/// Map `length` bytes of anonymous private memory, or return null so V8
/// raises a `RangeError` instead of terminating the process.
#[cfg(unix)]
fn large_mapping(length: usize) -> *mut c_void {
    let mapping = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if mapping == libc::MAP_FAILED {
        return std::ptr::null_mut();
    }
    mapping
}

/// Free the backing store through the path that produced it.
///
/// V8 passes the byte length it recorded when the backing store was
/// allocated, so the same threshold selects between `munmap` and `free`.
#[cfg(unix)]
unsafe extern "C" fn free(_: &FallibleAllocator, data: *mut c_void, length: usize) {
    if data.is_null() {
        return;
    }
    if length >= MMAP_THRESHOLD {
        unsafe { libc::munmap(data, length) };
    } else {
        unsafe { libc::free(data) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn run_script(scope: &mut v8::PinScope<'_, '_>, source: &str) -> Option<String> {
        let source = v8::String::new(scope, source)?;
        let script = v8::Script::compile(scope, source, None)?;
        let value = crate::script_execution::execute_compiled_script(scope, script)?;
        Some(value.to_string(scope)?.to_rust_string_lossy(scope))
    }

    fn with_isolate_allocator(
        allocator: v8::UniqueRef<v8::Allocator>,
        run: impl FnOnce(&mut v8::PinScope<'_, '_>),
    ) {
        let mut isolate =
            v8::Isolate::new(v8::CreateParams::default().array_buffer_allocator(allocator));
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        run(scope);
    }

    fn with_fallible_isolate(run: impl FnOnce(&mut v8::PinScope<'_, '_>)) {
        with_isolate_allocator(fallible_allocator(), run);
    }

    #[test]
    fn wpt_crashtest_int32_array_allocation_succeeds() {
        crate::ensure_v8_for_test();
        with_fallible_isolate(|scope| {
            // The WPT crashtest allocation, one element past the end: a
            // 2,147,483,644-byte backing store.
            assert_eq!(
                run_script(
                    scope,
                    "const a = new Int32Array(536870911); a[536870910] = 7; a[0] = 9; a[536870910] + a[0]",
                ),
                Some("16".to_owned()),
            );
            assert_eq!(
                run_script(scope, "new ArrayBuffer(0).byteLength"),
                Some("0".to_owned()),
            );
            // `Allocate` must hand V8 zero-filled memory even below the mmap
            // threshold, where calloc does the work.
            assert_eq!(
                run_script(
                    scope,
                    "const b = new Uint8Array(97); b.every(value => value === 0)",
                ),
                Some("true".to_owned()),
            );
        });
    }

    #[test]
    fn failed_backing_store_allocation_raises_range_error() {
        crate::ensure_v8_for_test();
        struct NullAllocator;
        static NULL_ALLOCATOR: NullAllocator = NullAllocator;
        unsafe extern "C" fn null_allocate(_: &NullAllocator, _: usize) -> *mut c_void {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn ignore_free(_: &NullAllocator, _: *mut c_void, _: usize) {}
        extern "C" fn ignore_drop(_: *const NullAllocator) {}
        static NULL_VTABLE: v8::RustAllocatorVtable<NullAllocator> = v8::RustAllocatorVtable {
            allocate: null_allocate,
            allocate_uninitialized: null_allocate,
            free: ignore_free,
            drop: ignore_drop,
        };
        // SAFETY: `NULL_ALLOCATOR` is a valid `&'static NullAllocator` matching
        // `NULL_VTABLE`, and the callbacks never call back into V8.
        let allocator = unsafe { v8::new_rust_allocator(&NULL_ALLOCATOR, &NULL_VTABLE) };
        with_isolate_allocator(allocator, |scope| {
            // A null from the allocator must surface as a catchable exception,
            // never as process termination, whatever the requested size.
            assert_eq!(
                run_script(
                    scope,
                    "try { new Uint8Array(1024); 'no-throw' } catch (e) { e.name }",
                ),
                Some("RangeError".to_owned()),
            );
        });
    }

    #[test]
    fn allocation_sizes_around_the_threshold_round_trip() {
        crate::ensure_v8_for_test();
        with_fallible_isolate(|scope| {
            for size in [
                MMAP_THRESHOLD - 1,
                MMAP_THRESHOLD,
                MMAP_THRESHOLD + 1,
                MMAP_THRESHOLD * 4,
            ] {
                let script = format!(
                    "(() => {{ const a = new Uint8Array({size}); a[0] = 1; a[{size} - 1] = 2; return a[0] + a[{size} - 1]; }})()"
                );
                assert_eq!(
                    run_script(scope, &script),
                    Some("3".to_owned()),
                    "size {size}"
                );
            }
        });
    }
}
