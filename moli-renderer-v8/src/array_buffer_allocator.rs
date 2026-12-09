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
use std::sync::OnceLock;

#[cfg(unix)]
const MMAP_THRESHOLD: usize = 1 << 20;

#[cfg(unix)]
struct FallibleAllocator;

#[cfg(unix)]
static FALLIBLE_ALLOCATOR: FallibleAllocator = FallibleAllocator;

#[cfg(unix)]
static PAGE_SIZE: OnceLock<usize> = OnceLock::new();

#[cfg(unix)]
fn page_size() -> usize {
    *PAGE_SIZE.get_or_init(|| unsafe { libc::sysconf(libc::_SC_PAGESIZE).max(0) as usize })
}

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
        // matching `VTABLE`, and the returned allocator owns the only reference
        // to that handle. The vtable callbacks never call back into V8.
        unsafe { v8::new_rust_allocator(&FALLIBLE_ALLOCATOR, &VTABLE) }
    }
    #[cfg(not(unix))]
    {
        v8::array_buffer::new_default_allocator()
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
/// V8 passes the byte length recorded when the backing store was allocated,
/// and every mapping this allocator hands out starts on a page boundary, so a
/// non-page-aligned pointer can only have come from the allocator shim.
#[cfg(unix)]
unsafe extern "C" fn free(_: &FallibleAllocator, data: *mut c_void, length: usize) {
    if data.is_null() {
        return;
    }
    let page_aligned = page_size() > 0 && data.addr().is_multiple_of(page_size());
    if length >= MMAP_THRESHOLD && page_aligned {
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

    fn with_fallible_isolate(run: impl FnOnce(&mut v8::PinScope<'_, '_>)) {
        let mut isolate = v8::Isolate::new(
            v8::CreateParams::default().array_buffer_allocator(fallible_allocator()),
        );
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        run(scope);
    }

    #[test]
    fn oversized_typed_array_backing_store_succeeds_and_throws_beyond_address_space() {
        crate::ensure_v8_for_test();
        with_fallible_isolate(|scope| {
            // The WPT crashtest allocation: ~2 GiB, one element past the end.
            assert_eq!(
                run_script(
                    scope,
                    "const a = new Uint8Array(536870911); a[536870910] = 7; a[536870910]",
                ),
                Some("7".to_owned()),
            );
            // Far beyond the address space: the mmap fails and V8 must raise
            // instead of terminating the process.
            assert_eq!(
                run_script(
                    scope,
                    "try { new Uint8Array(8796093022208); 'no-throw' } catch (e) { e.name }",
                ),
                Some("RangeError".to_owned()),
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
