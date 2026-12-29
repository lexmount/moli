//! Ends the script of one isolate when its V8 heap is full.
//!
//! V8 aborts the whole process at the heap limit of an isolate, and one process
//! serves every page. V8 asks this callback first. It stops the script and lends
//! the heap enough room to unwind, so that only the page or worker is lost.

use std::{
    cell::Cell,
    ffi::c_void,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::v8_execution_watchdog::V8ExecutionWatchdog;

/// More than the largest single object of a V8 heap, an array of 2^27 doubles:
/// V8 finishes the allocation at hand before it stops the script.
const UNWINDING_HEADROOM_BYTES: usize = 1280 * 1024 * 1024;

pub(crate) struct V8HeapLimit {
    isolate: v8::IsolateHandle,
    is_exhausted: Cell<bool>,
    /// The limit before the first crash, while the heap still has more.
    raised_from: Cell<Option<usize>>,
    /// The limit that V8 reports for the whole heap when it is not raised.
    original_total: usize,
    worker_termination: Option<Arc<AtomicBool>>,
}

impl V8HeapLimit {
    /// The caller must keep the result until V8 has disposed of the isolate:
    /// the last garbage collections can still reach the limit.
    pub(crate) fn install(
        isolate: &mut v8::Isolate,
        worker_termination: Option<Arc<AtomicBool>>,
    ) -> Rc<Self> {
        let limit = Rc::new(Self {
            isolate: isolate.thread_safe_handle(),
            is_exhausted: Cell::new(false),
            raised_from: Cell::new(None),
            original_total: isolate.get_heap_statistics().heap_size_limit(),
            worker_termination,
        });
        limit.register(isolate);
        isolate.set_slot(Rc::clone(&limit));
        moli_v8_util::js::install_isolate_termination_check(
            isolate,
            V8ExecutionWatchdog::must_stop_execution,
        );

        limit
    }

    fn register(&self, isolate: &mut v8::Isolate) {
        isolate.add_near_heap_limit_callback(
            stop_script_near_heap_limit,
            std::ptr::from_ref(self).cast_mut().cast(),
        );
    }

    pub(crate) fn is_exhausted(&self) -> bool {
        self.is_exhausted.get()
    }

    /// V8 forgets a termination once the script has unwound. Until the page has
    /// reported its crash, a following script must not fill the heap again.
    pub(crate) fn stop_script_if_exhausted(&self) {
        if self.is_exhausted() {
            self.isolate.terminate_execution();
        }
    }

    /// Hands the crash to the page whose turn has just ended. Related pages in
    /// the same isolate may run again, but not the microtasks it has left.
    pub(crate) fn take_exhaustion(&self, isolate: &mut v8::Isolate) -> bool {
        if !self.is_exhausted() {
            return false;
        }

        // No checkpoint has run since the heap was full. V8 drops the queue
        // when a termination interrupts it.
        self.stop_script_if_exhausted();
        isolate.perform_microtask_checkpoint();

        self.is_exhausted.set(false);
        self.isolate.cancel_terminate_execution();

        true
    }

    /// Takes back the room lent for unwinding. Related pages share the isolate,
    /// so the limit would otherwise grow with every crash. V8 keeps the limit
    /// above the memory still in use; a later call can lower it further.
    pub(crate) fn restore(&self, isolate: &mut v8::Isolate) {
        let Some(original_limit) = self.raised_from.get() else {
            return;
        };
        if self.is_exhausted() {
            return;
        }

        // V8 lowers a limit only when it removes the callback.
        isolate.remove_near_heap_limit_callback(stop_script_near_heap_limit, original_limit);
        self.register(isolate);

        if isolate.get_heap_statistics().heap_size_limit() <= self.original_total {
            self.raised_from.set(None);
        }
    }
}

/// Runs inside a garbage collection and therefore must not touch the heap.
unsafe extern "C" fn stop_script_near_heap_limit(
    data: *mut c_void,
    current_heap_limit: usize,
    _initial_heap_limit: usize,
) -> usize {
    // SAFETY: `data` is the `V8HeapLimit` its owner keeps until the isolate is
    // disposed. V8 calls this on the thread that runs the isolate.
    let limit = unsafe { &*data.cast::<V8HeapLimit>() };
    tracing::warn!(
        current_heap_limit,
        "V8 heap limit reached; stopping its script"
    );
    limit.is_exhausted.set(true);
    if limit.raised_from.get().is_none() {
        limit.raised_from.set(Some(current_heap_limit));
    }
    if let Some(termination) = &limit.worker_termination {
        termination.store(true, Ordering::Release);
    }
    limit.isolate.terminate_execution();

    current_heap_limit.saturating_add(UNWINDING_HEADROOM_BYTES)
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use moli_v8_util::js::JsFailure;

    use super::*;

    const TEST_HEAP_LIMIT_BYTES: usize = 32 * 1024 * 1024;

    struct SmallIsolate {
        isolate: v8::OwnedIsolate,
        limit: Rc<V8HeapLimit>,
    }

    impl SmallIsolate {
        fn new() -> Self {
            crate::ensure_v8_for_test();
            let mut isolate =
                v8::Isolate::new(v8::CreateParams::default().heap_limits(0, TEST_HEAP_LIMIT_BYTES));
            let limit = V8HeapLimit::install(&mut isolate, None);

            Self { isolate, limit }
        }

        /// `None` means that the script was terminated.
        fn evaluate(&mut self, source: &str) -> Option<String> {
            let scope = pin!(v8::HandleScope::new(&mut self.isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let source = v8::String::new(scope, source)?;
            let script = v8::Script::compile(scope, source, None)?;
            let value = crate::script_execution::execute_compiled_script(scope, script).ok()?;

            Some(value.to_string(scope)?.to_rust_string_lossy(scope))
        }
    }

    #[test]
    fn no_further_script_runs_until_the_crash_is_taken() {
        let mut page = SmallIsolate::new();
        assert_eq!(page.evaluate("'ran'").as_deref(), Some("ran"));

        let result = page.evaluate("const kept = []; for (;;) kept.push([1, 2, 3]);");
        assert_eq!(result, None);
        assert!(page.limit.is_exhausted());

        page.limit.stop_script_if_exhausted();
        assert_eq!(page.evaluate("for (;;) {}"), None);

        page.limit.stop_script_if_exhausted();
        assert!(page.limit.take_exhaustion(&mut page.isolate));
        assert!(!page.limit.take_exhaustion(&mut page.isolate));
        assert_eq!(page.evaluate("'ran'").as_deref(), Some("ran"));
    }

    #[test]
    fn a_full_heap_drops_the_microtasks_of_its_page() {
        struct MicrotaskRan;

        fn record_microtask<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            _args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'s>,
        ) {
            scope.set_slot(MicrotaskRan);
        }

        let mut page = SmallIsolate::new();
        page.isolate
            .set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        let scope = pin!(v8::HandleScope::new(&mut page.isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let name = v8::String::new(scope, "record").unwrap();
        let record = v8::Function::new(scope, record_microtask).unwrap();
        context
            .global(scope)
            .set(scope, name.into(), record.into())
            .unwrap();
        let source = v8::String::new(
            scope,
            "Promise.resolve().then(() => record());
             const kept = []; for (;;) kept.push([1, 2, 3]);",
        )
        .unwrap();
        let script = v8::Script::compile(scope, source, None).unwrap();
        let result = crate::script_execution::execute_compiled_script(scope, script);
        assert!(matches!(result, Err(JsFailure::Terminated)));

        let checkpoint = crate::script_execution::perform_animation_microtask_checkpoint(scope);
        assert_eq!(checkpoint, Err(JsFailure::Terminated));
        assert!(scope.get_slot::<MicrotaskRan>().is_none());

        // A related page in the same isolate must not run them either.
        assert!(page.limit.take_exhaustion(scope));
        let checkpoint = crate::script_execution::perform_animation_microtask_checkpoint(scope);
        assert_eq!(checkpoint, Ok(()));
        assert!(scope.get_slot::<MicrotaskRan>().is_none());

        // Its own microtasks run as usual.
        let source = v8::String::new(scope, "Promise.resolve().then(() => record());").unwrap();
        let script = v8::Script::compile(scope, source, None).unwrap();
        crate::script_execution::execute_compiled_script(scope, script).unwrap();
        crate::script_execution::perform_animation_microtask_checkpoint(scope).unwrap();
        assert!(scope.get_slot::<MicrotaskRan>().is_some());
    }

    #[test]
    fn repeated_exhaustion_does_not_raise_the_limit() {
        let mut page = SmallIsolate::new();
        let original_limit = page.isolate.get_heap_statistics().heap_size_limit();

        for _ in 0..3 {
            let result = page.evaluate("const kept = []; for (;;) kept.push([1, 2, 3]);");
            assert_eq!(result, None);
            assert!(page.limit.take_exhaustion(&mut page.isolate));

            page.isolate.low_memory_notification();
            page.limit.restore(&mut page.isolate);
            assert_eq!(
                page.isolate.get_heap_statistics().heap_size_limit(),
                original_limit
            );
        }
    }

    #[test]
    fn a_single_allocation_above_the_limit_does_not_abort() {
        let mut page = SmallIsolate::new();

        // Reading a character flattens the string into one block of 128 MiB.
        let result = page.evaluate("'x'.repeat(2 ** 27).charCodeAt(0); for (;;) {}");

        assert_eq!(result, None);
        assert!(page.limit.is_exhausted());
    }
}
