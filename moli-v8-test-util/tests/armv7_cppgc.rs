#![cfg(all(target_os = "linux", target_arch = "arm"))]

use std::ffi::CStr;
use std::mem::align_of;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use v8::cppgc::{self, EmbedderStackState, GarbageCollected, GetRustObj, Visitor};

#[derive(Default)]
struct Lifecycle {
    traces: AtomicUsize,
    drops: AtomicUsize,
}

#[repr(align(8))]
struct Align8;

#[repr(C)]
struct Probe<A> {
    lifecycle: Arc<Lifecycle>,
    _alignment: [A; 0],
}

// SAFETY: Probe does not hold any references managed by cppgc.
unsafe impl<A> GarbageCollected for Probe<A> {
    fn trace(&self, _: &mut Visitor) {
        self.lifecycle.traces.fetch_add(1, Ordering::Relaxed);
    }

    fn get_name(&self) -> &'static CStr {
        c"ARMv7 cppgc alignment probe"
    }
}

impl<A> Drop for Probe<A> {
    fn drop(&mut self) {
        self.lifecycle.drops.fetch_add(1, Ordering::Relaxed);
    }
}

fn root_probe<const TAG: u16, A: 'static>(
    scope: &mut v8::PinScope<'_, '_>,
    lifecycle: &Arc<Lifecycle>,
) -> v8::Global<v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    template.set_internal_field_count(1);
    let wrapper = template.new_instance(scope).unwrap();
    // SAFETY: Keep the pointer on the stack until the V8 object owns it.
    let probe = unsafe {
        cppgc::make_garbage_collected(
            scope.get_cpp_heap().unwrap(),
            Probe::<A> {
                lifecycle: lifecycle.clone(),
                _alignment: [],
            },
        )
    };
    assert_eq!(probe.get_rust_obj().addr() % align_of::<Probe<A>>(), 0);
    // SAFETY: The test uses a separate tag for each probe type in this heap.
    unsafe { v8::Object::wrap::<TAG, _>(scope, wrapper, &probe) };
    v8::Global::new(scope, wrapper)
}

#[test]
fn armv7_cppgc_aligns_traces_and_collects_rust_objects() {
    assert_eq!(align_of::<Probe<()>>(), 4);
    assert_eq!(align_of::<Probe<Align8>>(), 8);

    let platform = v8::new_default_platform(0, false).make_shared();
    moli_v8_test_util::ensure_v8_with_flags_and_platform(Some("--expose-gc"), || platform.clone());
    let heap = cppgc::Heap::create(
        platform,
        cppgc::HeapCreateParams {
            marking_support: cppgc::MarkingType::Atomic,
            sweeping_support: cppgc::SweepingType::Atomic,
        },
    );
    let mut isolate = v8::Isolate::new(v8::CreateParams::default().cpp_heap(heap));
    let regular = Arc::new(Lifecycle::default());
    let aligned = Arc::new(Lifecycle::default());
    let roots = {
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        (
            root_probe::<1, ()>(scope, &regular),
            root_probe::<2, Align8>(scope, &aligned),
        )
    };

    let heap = isolate.get_cpp_heap().unwrap();
    // SAFETY: The allocation scopes have ended. The only roots are V8 globals.
    unsafe { heap.collect_garbage_for_testing(EmbedderStackState::NoHeapPointers) };
    for lifecycle in [&regular, &aligned] {
        assert!(lifecycle.traces.load(Ordering::Relaxed) > 0);
        assert_eq!(lifecycle.drops.load(Ordering::Relaxed), 0);
    }

    drop(roots);
    // SAFETY: Neither the stack nor V8 globals hold either probe.
    unsafe { heap.collect_garbage_for_testing(EmbedderStackState::NoHeapPointers) };
    for lifecycle in [&regular, &aligned] {
        assert_eq!(lifecycle.drops.load(Ordering::Relaxed), 1);
    }
}
