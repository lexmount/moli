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

#[cfg(unix)]
use std::ffi::c_void;

#[cfg(unix)]
const MMAP_THRESHOLD: usize = 1 << 20;

#[cfg(unix)]
struct FallibleAllocator {
    #[cfg(test)]
    fail_mapping: bool,
}

#[cfg(unix)]
static FALLIBLE_ALLOCATOR: FallibleAllocator = FallibleAllocator {
    #[cfg(test)]
    fail_mapping: false,
};

/// The isolate create-params allocator used by every renderer agent isolate.
pub fn fallible_allocator() -> v8::UniqueRef<v8::Allocator> {
    #[cfg(unix)]
    {
        new_allocator(&FALLIBLE_ALLOCATOR)
    }
    #[cfg(not(unix))]
    {
        v8::new_default_allocator()
    }
}

#[cfg(unix)]
fn new_allocator(allocator: &'static FallibleAllocator) -> v8::UniqueRef<v8::Allocator> {
    static VTABLE: v8::RustAllocatorVtable<FallibleAllocator> = v8::RustAllocatorVtable {
        allocate,
        allocate_uninitialized,
        free,
        drop: drop_handle,
    };
    // SAFETY: The handle is static and matches the vtable's type. The callbacks
    // do not mutate the handle or call back into V8.
    unsafe { v8::new_rust_allocator(allocator, &VTABLE) }
}

#[cfg(unix)]
unsafe extern "C" fn allocate(allocator: &FallibleAllocator, length: usize) -> *mut c_void {
    if length >= MMAP_THRESHOLD {
        // Anonymous mappings are zero-filled by the kernel.
        large_mapping(allocator, length)
    } else if length == 0 {
        // V8 normally short-circuits zero-length buffers before calling the
        // allocator; keep the free() pairing valid if it ever does not.
        unsafe { libc::malloc(1) }
    } else {
        unsafe { libc::calloc(length, 1) }
    }
}

#[cfg(unix)]
unsafe extern "C" fn allocate_uninitialized(
    allocator: &FallibleAllocator,
    length: usize,
) -> *mut c_void {
    if length >= MMAP_THRESHOLD {
        large_mapping(allocator, length)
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
fn large_mapping(_allocator: &FallibleAllocator, length: usize) -> *mut c_void {
    // A zero length makes the actual mmap call fail deterministically in the test
    // isolate, without memory pressure or a process-wide fault injection.
    #[cfg(test)]
    let length = if _allocator.fail_mapping { 0 } else { length };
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

    static FAILING_MMAP_ALLOCATOR: FallibleAllocator = FallibleAllocator { fail_mapping: true };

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
        let allocator = new_allocator(&FAILING_MMAP_ALLOCATOR);
        with_isolate_allocator(allocator, |scope| {
            let script = format!(
                "try {{ new Uint8Array({MMAP_THRESHOLD}); 'no-throw' }} catch (e) {{ e.name }}"
            );
            assert_eq!(run_script(scope, &script), Some("RangeError".to_owned()),);
            assert_eq!(
                run_script(scope, "new Uint8Array(97).length"),
                Some("97".to_owned()),
            );
        });
    }

    #[test]
    fn resizable_backing_store_uses_v8_page_allocator() {
        crate::ensure_v8_for_test();
        let allocator = new_allocator(&FAILING_MMAP_ALLOCATOR);
        with_isolate_allocator(allocator, |scope| {
            let script = format!(
                r#"(() => {{
                    const initial = {MMAP_THRESHOLD};
                    const limit = initial * 2;
                    const buffer = new ArrayBuffer(initial, {{maxByteLength: limit}});
                    const view = new Uint8Array(buffer);
                    view[initial - 1] = 9;
                    buffer.resize(limit);
                    const grew = view.length === limit && view[initial - 1] === 9;
                    buffer.resize(initial / 2);
                    buffer.resize(limit);
                    return grew && view[initial - 1] === 0;
                }})()"#
            );
            assert_eq!(run_script(scope, &script), Some("true".to_owned()));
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
