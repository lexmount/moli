use std::{
    cell::RefCell,
    collections::HashMap,
    pin::pin,
    rc::{Rc, Weak},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::RendererInspectorSessionExecutorLocal;
use crate::devtools::ingress::io::RendererInspectorIoOwnerWake;
#[cfg(feature = "devtools")]
use crate::devtools::ingress::main::{
    RendererInspectorMainOwnerDispatch, RendererInspectorMainOwnerWake,
};
use crate::devtools::route::RendererInspectorSessionExecutorRouteId;
#[cfg(feature = "devtools")]
use crate::inspector_microtasks::with_scoped_inspector_microtasks;

thread_local! {
    static INSPECTOR_SESSION_EXECUTORS: RefCell<HashMap<RendererInspectorSessionExecutorRouteId, Weak<RendererInspectorSessionExecutorLocal>>> =
        RefCell::new(HashMap::new());
}

static NEXT_SESSION_EXECUTOR_ROUTE_ID: AtomicUsize = AtomicUsize::new(1);

struct EnteredOwnerWakeIsolateGuard(*mut v8::Isolate);

impl Drop for EnteredOwnerWakeIsolateGuard {
    fn drop(&mut self) {
        // SAFETY: the owner wake enters this exact isolate immediately before
        // constructing the guard, and all V8 scopes created afterwards have
        // been dropped before this guard runs.
        unsafe {
            finish_page_close_termination(&mut *self.0);
            (*self.0).exit();
        }
    }
}

pub(super) fn allocate_session_executor_route_id() -> usize {
    NEXT_SESSION_EXECUTOR_ROUTE_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .expect("renderer Inspector session-executor route ID exhausted")
}

pub(super) fn register_session_executor(
    route_id: RendererInspectorSessionExecutorRouteId,
    executor: &Rc<RendererInspectorSessionExecutorLocal>,
) {
    let previous = INSPECTOR_SESSION_EXECUTORS.with(|executors| {
        executors
            .borrow_mut()
            .insert(route_id, Rc::downgrade(executor))
    });
    assert!(
        previous.is_none(),
        "renderer Inspector session-executor route IDs must be unique"
    );
}

pub(super) fn unregister_session_executor(route_id: RendererInspectorSessionExecutorRouteId) {
    let _ = INSPECTOR_SESSION_EXECUTORS.try_with(|executors| {
        executors.borrow_mut().remove(&route_id);
    });
}

fn session_executor(
    route_id: RendererInspectorSessionExecutorRouteId,
) -> Option<Rc<RendererInspectorSessionExecutorLocal>> {
    INSPECTOR_SESSION_EXECUTORS
        .try_with(|executors| executors.borrow().get(&route_id).and_then(Weak::upgrade))
        .ok()
        .flatten()
}

pub(super) unsafe extern "C" fn dispatch_inspector_interrupt(
    isolate: v8::UnsafeRawIsolatePtr,
    data: *mut std::ffi::c_void,
) {
    // Route IDs are process-unique. An interrupt left over from a retired
    // Page cannot acquire a replacement executor, even on the same isolate.
    let route = RendererInspectorSessionExecutorRouteId::new(data.addr());
    let Some(session_executor) = session_executor(route) else {
        return;
    };
    let mut isolate_ptr = isolate;
    let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut isolate_ptr) };
    if session_executor.target.claim_page_close_interrupt()
        && terminate_entered_page_for_close(isolate, &session_executor)
    {
        return;
    }
    dispatch_environment_notifications(&session_executor, isolate);
    #[cfg(feature = "devtools")]
    with_scoped_inspector_microtasks(isolate, || {
        session_executor.dispatch_next_io_command_from_interrupt();
    });
    #[cfg(not(feature = "devtools"))]
    session_executor
        .target
        .io_ref()
        .acknowledge_environment_wake(true);
}

// Isolate-local only while V8 is unwinding. Page admission belongs to the
// Page and outlives this marker, including between scripts in the same turn.
struct InspectorPageCloseTermination;

pub(crate) fn page_close_termination_active(context: v8::Local<'_, v8::Context>) -> bool {
    if let Some(binding) = crate::common_runtime::CommonRuntimeBinding::installed(context) {
        return binding.should_stop();
    }
    // Inspector-only contexts have just a route. Once its executor is gone,
    // a retained context must still be treated as stopped.
    context
        .get_slot::<RendererInspectorSessionExecutorRouteId>()
        .is_some_and(|route| {
            session_executor(*route).is_none_or(|executor| executor.execution_stop.get())
        })
}

fn terminate_entered_page_for_close(
    isolate: &mut v8::Isolate,
    executor: &RendererInspectorSessionExecutorLocal,
) -> bool {
    let owns_entry = {
        let scope = pin!(v8::HandleScope::new(isolate));
        let scope = &mut scope.init();
        let Some(context) = scope.try_get_entered_or_microtask_context() else {
            return false;
        };
        context
            .get_slot::<RendererInspectorSessionExecutorRouteId>()
            .is_some_and(|entered| *entered == executor.route_id)
    };
    if owns_entry {
        executor.execution_stop.set(true);
        isolate.set_slot(InspectorPageCloseTermination);
        isolate.terminate_execution();
    }
    owns_entry
}

/// Clear only our close-induced termination, after all entered contexts have
/// unwound. The next live Page in this isolate must be able to run normally.
pub(crate) fn finish_page_close_termination(isolate: &mut v8::Isolate) {
    if isolate
        .get_slot::<InspectorPageCloseTermination>()
        .is_none()
    {
        return;
    }
    let still_entered = {
        let scope = pin!(v8::HandleScope::new(isolate));
        scope
            .init()
            .try_get_entered_or_microtask_context()
            .is_some()
    };
    if !still_entered {
        // Only the Page owner acknowledges retirement. Here we only make
        // the shared isolate usable again for other Pages.
        isolate.remove_slot::<InspectorPageCloseTermination>();
        isolate.cancel_terminate_execution();
    }
}

pub(crate) fn dispatch_inspector_io_owner_wake(wake: RendererInspectorIoOwnerWake) {
    let Some(session_executor) = session_executor(wake.route_id()) else {
        return;
    };
    let isolate = unsafe { &mut *session_executor.isolate.get() };
    let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
    // Unlike an interrupt or a nested pause-loop dispatch, an owner wake enters
    // Inspector while no JavaScript callback is on the stack. Establish the V8
    // handle boundary explicitly: Inspector commands may lazily allocate V8
    // objects even when the inspected page itself is idle (for example, the
    // regex context used by Debugger.setBreakpointByUrl).
    // SAFETY: this wake is executed synchronously on the isolate's renderer
    // owner thread. V8 permits re-entry and restores any previously entered
    // isolate when the matching exit runs.
    unsafe {
        isolate.enter();
    }
    let _entered_isolate = EnteredOwnerWakeIsolateGuard(isolate);
    dispatch_environment_notifications(&session_executor, isolate);
    #[cfg(feature = "devtools")]
    let scope = pin!(v8::HandleScope::new(isolate));
    #[cfg(feature = "devtools")]
    let scope = &mut scope.init();
    #[cfg(feature = "devtools")]
    let completes_termination = with_scoped_inspector_microtasks(scope, || {
        session_executor.dispatch_next_io_command_from_owner()
    });
    #[cfg(feature = "devtools")]
    if completes_termination {
        // V8 acknowledges terminateExecution when an API call unwinds. An
        // idle receiver has no author call, and an empty session may not even
        // have a default realm. A private no-op call supplies that boundary;
        // it never runs page code or drains a page's microtask queue.
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let scope = pin!(v8::TryCatch::new(scope));
        let scope = &mut scope.init();
        fn complete_idle_call(
            _: &mut v8::PinScope,
            _: v8::FunctionCallbackArguments,
            _: v8::ReturnValue,
        ) {
        }
        if let Some(callback) = v8::Function::new(scope, complete_idle_call) {
            let receiver = v8::undefined(scope).into();
            let _ = crate::script_execution::call_function(scope, callback, receiver, &[]);
        }
    }
    #[cfg(not(feature = "devtools"))]
    session_executor
        .target
        .io_ref()
        .acknowledge_environment_wake(false);
}

#[cfg(feature = "devtools")]
pub(crate) fn dispatch_inspector_main_owner_wake(
    wake: RendererInspectorMainOwnerWake,
) -> Option<RendererInspectorMainOwnerDispatch> {
    let session_executor = session_executor(wake.route_id())?;
    // Main and IO have separate owner wake channels. Do not let selection of
    // a Main wake overtake an environment notification already in IO ingress.
    // Only enter V8 when there is concrete notification work to execute.
    if let Some(invalidation) = session_executor
        .environment_ingress()
        .claim_environment_invalidation()
    {
        let isolate = unsafe { &mut *session_executor.isolate.get() };
        let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
        unsafe { isolate.enter() };
        let _entered_isolate = EnteredOwnerWakeIsolateGuard(isolate);
        invalidation.notify_isolate(isolate);
    }
    session_executor.claim_next_main_command_from_owner()
}

fn dispatch_environment_notifications(
    session_executor: &RendererInspectorSessionExecutorLocal,
    isolate: &mut v8::Isolate,
) {
    // Consume one merged batch. A publication racing application retains its
    // own wake instead of making this callback drain an unbounded producer.
    if let Some(invalidation) = session_executor
        .environment_ingress()
        .claim_environment_invalidation()
    {
        invalidation.notify_isolate(isolate);
    }
}
