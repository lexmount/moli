//! Process-stable timeout ownership for synchronous V8 execution.
//!
//! JavaScript execution can hold the renderer owner thread indefinitely, so a
//! timeout cannot depend on that owner, its Tokio runtime, or a V8 foreground
//! task being polled. The service below owns one process-lifetime thread and
//! accepts deadlines from script, timer, lifecycle and Page-close owners.
//!
//! A registration is removed when its guard is disarmed or dropped. Expiry and
//! disarm serialize on the registration itself, which guarantees that a
//! cancellation can never race ahead of a later `terminate_execution()` call.
//!
//! Synchronous native I/O can suspend the active registrations on its owner
//! thread. Resuming preserves each remaining JS budget and replaces its
//! deadline key so an expiry dequeued before the wait cannot terminate it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

// Scripts, window timers and lifecycle dispatch share this wall-clock budget.
// Runaway-script tests select a short timeout with override_timeout_for_test.
const EXECUTION_TIMEOUT: Duration = Duration::from_secs(30);

// A native TryCatch may consume a termination before the outer V8 entry
// returns. Keep the owner responsible for stopping that entry until it exits.
pub(crate) const TERMINATION_RETRY_DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum V8ExecutionWatchdogKind {
    ScriptTurn,
    TimerCallback,
    AnimationFrameCallback,
    LifecycleEvent,
    FocusFixup,
    RenderingObservers,
    SvgAnimationEvents,
}

#[cfg(test)]
impl V8ExecutionWatchdogKind {
    const fn override_index(self) -> usize {
        match self {
            Self::ScriptTurn => 0,
            Self::TimerCallback => 1,
            Self::LifecycleEvent => 2,
            Self::AnimationFrameCallback => 3,
            Self::FocusFixup => 4,
            Self::RenderingObservers => 5,
            Self::SvgAnimationEvents => 6,
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static V8_EXECUTION_WATCHDOG_TIMEOUT_OVERRIDES:
        std::cell::Cell<[Option<Duration>; 7]> =
            const { std::cell::Cell::new([None; 7]) };
}

#[cfg(test)]
fn v8_execution_watchdog_timeout(kind: V8ExecutionWatchdogKind, fallback: Duration) -> Duration {
    V8_EXECUTION_WATCHDOG_TIMEOUT_OVERRIDES
        .with(|overrides| overrides.get()[kind.override_index()].unwrap_or(fallback))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum V8ExecutionWatchdogOutcome {
    Completed,
    TimedOut,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct V8ExecutionWatchdogRegistrationKey {
    deadline: Instant,
    sequence: u64,
}

enum V8ExecutionWatchdogRegistrationState {
    Armed(V8ExecutionWatchdogRegistrationKey),
    Paused { remaining: Duration, depth: usize },
    Completed,
    TimedOut { _retry: Option<V8WatchdogDeadline> },
}

struct V8ExecutionWatchdogRegistration {
    kind: V8ExecutionWatchdogKind,
    isolate: v8::IsolateHandle,
    expiry_started: AtomicBool,
    state: Mutex<V8ExecutionWatchdogRegistrationState>,
}

impl V8ExecutionWatchdogRegistration {
    fn has_timed_out(&self) -> bool {
        // Ordinary native calls only need a cheap negative check. Once expiry
        // starts, keep serializing with termination and cancellation as before.
        self.expiry_started.load(Ordering::Acquire)
            && matches!(
                *self.state.lock(),
                V8ExecutionWatchdogRegistrationState::TimedOut { .. }
            )
    }

    fn expire_if_armed(self: &Arc<Self>, key: V8ExecutionWatchdogRegistrationKey) {
        let mut state = self.state.lock();
        if !matches!(&*state,
            V8ExecutionWatchdogRegistrationState::Armed(current) if *current == key
        ) && !matches!(&*state,
            V8ExecutionWatchdogRegistrationState::TimedOut { _retry: Some(retry) } if retry.0 == key
        ) {
            return;
        }

        self.expire(&mut state);
    }

    fn expire(self: &Arc<Self>, state: &mut V8ExecutionWatchdogRegistrationState) {
        // Keep the registration lock across the termination request. A
        // concurrent disarm therefore either wins before this call and makes
        // it unreachable, or observes TimedOut only after termination has
        // already been delivered and can safely cancel it.
        self.expiry_started.store(true, Ordering::Release);
        let target_was_live = self.isolate.terminate_execution();
        if matches!(*state, V8ExecutionWatchdogRegistrationState::Armed(_)) {
            tracing::warn!(
                target: "moli_v8_watchdog",
                kind = ?self.kind,
                target_was_live,
                "V8 execution watchdog deadline elapsed"
            );
        }
        *state = V8ExecutionWatchdogRegistrationState::TimedOut {
            _retry: target_was_live
                .then(|| V8WatchdogDeadline::schedule(TERMINATION_RETRY_DELAY, self.clone())),
        };
    }

    fn disarm(&self) -> V8ExecutionWatchdogOutcome {
        let mut state = self.state.lock();
        match std::mem::replace(&mut *state, V8ExecutionWatchdogRegistrationState::Completed) {
            V8ExecutionWatchdogRegistrationState::TimedOut { .. } => {
                // `expire_if_armed()` holds this same lock until its
                // termination request has completed. Cancellation therefore
                // cannot be followed by a late termination from this
                // registration.
                let _ = self.isolate.cancel_terminate_execution();
                V8ExecutionWatchdogOutcome::TimedOut
            }
            V8ExecutionWatchdogRegistrationState::Armed(key) => {
                V8ExecutionWatchdogService::global().remove(key);
                V8ExecutionWatchdogOutcome::Completed
            }
            V8ExecutionWatchdogRegistrationState::Paused { .. }
            | V8ExecutionWatchdogRegistrationState::Completed => {
                V8ExecutionWatchdogOutcome::Completed
            }
        }
    }

    fn pause(self: &Arc<Self>) -> bool {
        let mut state = self.state.lock();
        match *state {
            V8ExecutionWatchdogRegistrationState::Armed(key) => {
                let now = Instant::now();
                if now >= key.deadline {
                    // A native wait must not revive an already exhausted JS
                    // budget, even if the service has not dequeued it yet.
                    self.expire(&mut state);
                    V8ExecutionWatchdogService::global().remove(key);
                    return false;
                }
                *state = V8ExecutionWatchdogRegistrationState::Paused {
                    remaining: key.deadline - now,
                    depth: 1,
                };
                V8ExecutionWatchdogService::global().remove(key);
                true
            }
            V8ExecutionWatchdogRegistrationState::Paused { remaining, depth } => {
                *state = V8ExecutionWatchdogRegistrationState::Paused {
                    remaining,
                    depth: depth.checked_add(1).expect("native wait nesting overflow"),
                };
                true
            }
            V8ExecutionWatchdogRegistrationState::Completed
            | V8ExecutionWatchdogRegistrationState::TimedOut { .. } => false,
        }
    }

    fn resume(self: &Arc<Self>) {
        let mut state = self.state.lock();
        let V8ExecutionWatchdogRegistrationState::Paused { remaining, depth } = *state else {
            return;
        };
        if depth > 1 {
            *state = V8ExecutionWatchdogRegistrationState::Paused {
                remaining,
                depth: depth - 1,
            };
            return;
        }
        // A fresh sequence prevents an expiry already dequeued before pause()
        // from terminating this resumed registration.
        let key = V8ExecutionWatchdogService::global().register(remaining, self.clone());
        *state = V8ExecutionWatchdogRegistrationState::Armed(key);
    }
}

/// Runs on the process watchdog thread without the service lock. A deadline
/// can already be in flight at cancellation, so recheck the owner's state.
pub(crate) trait V8WatchdogTask: Send + Sync {
    fn fire(self: Arc<Self>, key: V8ExecutionWatchdogRegistrationKey);
}

impl V8WatchdogTask for V8ExecutionWatchdogRegistration {
    fn fire(self: Arc<Self>, key: V8ExecutionWatchdogRegistrationKey) {
        self.expire_if_armed(key);
    }
}

pub(crate) struct V8WatchdogDeadline(V8ExecutionWatchdogRegistrationKey);

impl V8WatchdogDeadline {
    pub(crate) fn schedule(delay: Duration, task: Arc<dyn V8WatchdogTask>) -> Self {
        Self(V8ExecutionWatchdogService::global().register(delay, task))
    }
}

impl Drop for V8WatchdogDeadline {
    fn drop(&mut self) {
        V8ExecutionWatchdogService::global().remove(self.0);
    }
}

#[derive(Default)]
struct V8ExecutionWatchdogServiceState {
    next_sequence: u64,
    registrations: BTreeMap<V8ExecutionWatchdogRegistrationKey, Arc<dyn V8WatchdogTask>>,
}

impl V8ExecutionWatchdogServiceState {
    fn next_key(&mut self, timeout: Duration) -> V8ExecutionWatchdogRegistrationKey {
        let deadline = Instant::now()
            .checked_add(timeout)
            .expect("a V8 execution watchdog deadline must fit in Instant");
        let sequence = self.next_sequence;
        self.next_sequence = sequence
            .checked_add(1)
            .expect("V8 execution watchdog registration sequence exhausted");
        V8ExecutionWatchdogRegistrationKey { deadline, sequence }
    }
}

#[derive(Default)]
struct V8ExecutionWatchdogServiceShared {
    state: Mutex<V8ExecutionWatchdogServiceState>,
    changed: Condvar,
}

struct V8ExecutionWatchdogService {
    shared: Arc<V8ExecutionWatchdogServiceShared>,
}

impl V8ExecutionWatchdogService {
    fn global() -> &'static Self {
        static SERVICE: OnceLock<V8ExecutionWatchdogService> = OnceLock::new();
        SERVICE.get_or_init(Self::start)
    }

    fn start() -> Self {
        let shared = Arc::new(V8ExecutionWatchdogServiceShared::default());
        let worker_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("lm-v8-watchdog".to_owned())
            .spawn(move || run_v8_execution_watchdog_service(worker_shared))
            .expect("the process V8 execution watchdog service must start");
        #[cfg(test)]
        V8_EXECUTION_WATCHDOG_SERVICE_THREAD_STARTS
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self { shared }
    }

    fn register(
        &self,
        timeout: Duration,
        task: Arc<dyn V8WatchdogTask>,
    ) -> V8ExecutionWatchdogRegistrationKey {
        let key = {
            let mut state = self.shared.state.lock();
            let key = state.next_key(timeout);
            let previous = state.registrations.insert(key, task);
            assert!(
                previous.is_none(),
                "a V8 execution watchdog registration key must be unique"
            );
            key
        };
        self.shared.changed.notify_one();
        key
    }

    fn remove(&self, key: V8ExecutionWatchdogRegistrationKey) {
        let removed = self.shared.state.lock().registrations.remove(&key);
        if removed.is_some() {
            // The removed registration may have been the earliest deadline.
            // Wake the worker so it can immediately recompute its next wait.
            self.shared.changed.notify_one();
        }
    }
}

fn run_v8_execution_watchdog_service(shared: Arc<V8ExecutionWatchdogServiceShared>) {
    loop {
        let registration = {
            let mut state = shared.state.lock();
            loop {
                let Some((&key, _)) = state.registrations.first_key_value() else {
                    shared.changed.wait(&mut state);
                    continue;
                };
                let now = Instant::now();
                if key.deadline > now {
                    shared.changed.wait_for(&mut state, key.deadline - now);
                    continue;
                }
                break state
                    .registrations
                    .remove(&key)
                    .map(|registration| (key, registration));
            }
        };

        if let Some((key, registration)) = registration {
            // Registration operations can remove or rearm a deadline while
            // holding its lock. Release the service lock before taking it.
            registration.fire(key);
        }
    }
}

pub(crate) struct V8ExecutionWatchdog {
    registration: Option<Arc<V8ExecutionWatchdogRegistration>>,
    timeout: Duration,
    _thread_affine: PhantomData<Rc<()>>,
}

std::thread_local! {
    static ACTIVE_WATCHDOGS: RefCell<Vec<Weak<V8ExecutionWatchdogRegistration>>> =
        const { RefCell::new(Vec::new()) };
}

/// Excludes only a synchronous native wait from the active JS execution
/// budgets on this owner thread. No script may run while this guard is held.
pub(crate) struct V8ExecutionWatchdogNativeWait {
    registrations: Vec<Arc<V8ExecutionWatchdogRegistration>>,
    _thread_affine: PhantomData<Rc<()>>,
}

impl Drop for V8ExecutionWatchdogNativeWait {
    fn drop(&mut self) {
        for registration in &self.registrations {
            registration.resume();
        }
    }
}

// Keep recovery on the owner thread. The watchdog service can only stop
// the isolate, never access a Realm or a JS handle.
type TimeoutCleanup = Box<dyn FnOnce(&mut v8::PinScope<'_, '_>)>;

struct CallbackBudget {
    registration: Arc<V8ExecutionWatchdogRegistration>,
    cleanup: Vec<TimeoutCleanup>,
}

type CallbackDispatchWatchdogs = Rc<RefCell<Vec<CallbackBudget>>>;

struct PopCallbackDispatchWatchdog(CallbackDispatchWatchdogs);

impl Drop for PopCallbackDispatchWatchdog {
    fn drop(&mut self) {
        self.0.borrow_mut().pop();
    }
}

#[must_use]
pub(crate) struct V8ExecutionBudget {
    pop: PopCallbackDispatchWatchdog,
    watchdog: V8ExecutionWatchdog,
}

impl V8ExecutionBudget {
    pub(crate) fn finish(self, scope: &mut v8::PinScope<'_, '_>) -> Result<(), Duration> {
        let Self { pop, watchdog } = self;
        let timeout = watchdog.timeout;
        let cleanup = {
            let mut stack = pop.0.borrow_mut();
            let budget = stack.last_mut().expect("dispatch owns its budget");
            std::mem::take(&mut budget.cleanup)
        };
        drop(pop);
        match watchdog.disarm() {
            V8ExecutionWatchdogOutcome::Completed => Ok(()),
            V8ExecutionWatchdogOutcome::TimedOut => {
                for finish in cleanup {
                    if moli_v8_util::js::is_stopping(scope) {
                        // A surrounding budget may have expired during unwind.
                        V8ExecutionWatchdog::after_timeout(scope, finish);
                    } else {
                        finish(scope);
                    }
                }
                Err(timeout)
            }
        }
    }
}

impl V8ExecutionWatchdog {
    fn arm(kind: V8ExecutionWatchdogKind, isolate: v8::IsolateHandle, timeout: Duration) -> Self {
        #[cfg(test)]
        let timeout = v8_execution_watchdog_timeout(kind, timeout);
        let registration = Arc::new(V8ExecutionWatchdogRegistration {
            kind,
            isolate,
            expiry_started: AtomicBool::new(false),
            state: Mutex::new(V8ExecutionWatchdogRegistrationState::Completed),
        });
        {
            let mut state = registration.state.lock();
            let key = V8ExecutionWatchdogService::global().register(timeout, registration.clone());
            *state = V8ExecutionWatchdogRegistrationState::Armed(key);
        }
        ACTIVE_WATCHDOGS.with(|active| active.borrow_mut().push(Arc::downgrade(&registration)));
        Self {
            registration: Some(registration),
            timeout,
            _thread_affine: PhantomData,
        }
    }

    pub(crate) fn pause_for_native_wait() -> V8ExecutionWatchdogNativeWait {
        let mut registrations = ACTIVE_WATCHDOGS.with(|active| {
            let mut active = active.borrow_mut();
            active.retain(|registration| registration.strong_count() > 0);
            active.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
        });
        registrations.retain(|registration| registration.pause());
        V8ExecutionWatchdogNativeWait {
            registrations,
            _thread_affine: PhantomData,
        }
    }

    /// Bound the complete synchronous dispatch, including reentry from V8.
    /// Only this layer can arm a deadline. The owner's registration stays
    /// visible until all callbacks return, even if V8's flag was cleared.
    pub(crate) fn with_budget<'s, 'i, T>(
        scope: &mut v8::PinScope<'s, 'i>,
        kind: V8ExecutionWatchdogKind,
        dispatch: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> T,
    ) -> Result<T, Duration> {
        let budget = Self::begin_budget(scope, kind);
        let result = dispatch(scope);
        budget.finish(scope)?;
        Ok(result)
    }

    /// A rendering update can re-enter the same isolate in several scopes.
    /// Keep one budget on the callback stack across all those entries.
    pub(crate) fn begin_budget(
        scope: &mut v8::PinScope<'_, '_>,
        kind: V8ExecutionWatchdogKind,
    ) -> V8ExecutionBudget {
        let watchdog = Self::arm(kind, scope.thread_safe_handle(), EXECUTION_TIMEOUT);
        let slot = scope
            .get_slot::<CallbackDispatchWatchdogs>()
            .cloned()
            .unwrap_or_else(|| {
                let slot = CallbackDispatchWatchdogs::default();
                let budgets = Rc::clone(&slot);
                moli_v8_util::js::install_isolate_termination_check(scope, move |_| {
                    budgets
                        .borrow()
                        .iter()
                        .any(|budget| budget.registration.has_timed_out())
                });
                scope.set_slot(slot.clone());
                slot
            });
        let registration = watchdog
            .registration
            .as_ref()
            .expect("armed callback watchdog");
        slot.borrow_mut().push(CallbackBudget {
            registration: Arc::clone(registration),
            cleanup: Vec::new(),
        });
        V8ExecutionBudget {
            pop: PopCallbackDispatchWatchdog(slot),
            watchdog,
        }
    }

    pub(crate) fn with_script_budget<'s, 'i, T>(
        scope: &mut v8::PinScope<'s, 'i>,
        dispatch: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> T,
    ) -> Result<T, Duration> {
        Self::with_budget(scope, V8ExecutionWatchdogKind::ScriptTurn, dispatch)
    }

    /// Run one lifecycle operation and settle its budget before the owner
    /// handles completion, errors, or any subsequent checkpoint.
    pub(crate) fn with_lifecycle_budget<'s, 'i, T>(
        scope: &mut v8::PinScope<'s, 'i>,
        phase: &str,
        run: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        Self::with_budget(scope, V8ExecutionWatchdogKind::LifecycleEvent, run)
            .map_err(|timeout| anyhow::anyhow!("{phase} exceeded {timeout:?} and was terminated"))?
    }

    #[cfg(test)]
    pub(crate) fn override_timeout_for_test(
        kind: V8ExecutionWatchdogKind,
        timeout: Duration,
    ) -> V8ExecutionWatchdogTimeoutOverride {
        assert!(!timeout.is_zero(), "watchdog timeout must be non-zero");
        let previous = V8_EXECUTION_WATCHDOG_TIMEOUT_OVERRIDES.with(|overrides| {
            let mut values = overrides.get();
            let previous = values[kind.override_index()].replace(timeout);
            overrides.set(values);
            previous
        });
        V8ExecutionWatchdogTimeoutOverride { kind, previous }
    }

    /// Expose this budget to a synchronous dispatch, including its nested callbacks.
    /// Queue native completion work on the outermost expired budget.
    /// Only publish results or enqueue a later task here, never run author
    /// code. A permanent Page stop has no recovery phase.
    pub(crate) fn after_timeout(
        scope: &v8::PinScope<'_, '_>,
        finish: impl FnOnce(&mut v8::PinScope<'_, '_>) + 'static,
    ) {
        if let Some(stack) = scope.get_slot::<CallbackDispatchWatchdogs>()
            && let Some(budget) = stack
                .borrow_mut()
                .iter_mut()
                .find(|budget| budget.registration.has_timed_out())
        {
            budget.cleanup.push(Box::new(finish));
        }
    }

    fn disarm(mut self) -> V8ExecutionWatchdogOutcome {
        self.disarm_inner()
    }

    fn disarm_inner(&mut self) -> V8ExecutionWatchdogOutcome {
        let Some(registration) = self.registration.take() else {
            return V8ExecutionWatchdogOutcome::Completed;
        };
        let weak = Arc::downgrade(&registration);
        ACTIVE_WATCHDOGS.with(|active| {
            active.borrow_mut().retain(|entry| !entry.ptr_eq(&weak));
        });
        registration.disarm()
    }
}

impl Drop for V8ExecutionWatchdog {
    fn drop(&mut self) {
        let _ = self.disarm_inner();
    }
}

#[cfg(test)]
pub(crate) struct V8ExecutionWatchdogTimeoutOverride {
    kind: V8ExecutionWatchdogKind,
    previous: Option<Duration>,
}

#[cfg(test)]
impl Drop for V8ExecutionWatchdogTimeoutOverride {
    fn drop(&mut self) {
        V8_EXECUTION_WATCHDOG_TIMEOUT_OVERRIDES.with(|overrides| {
            let mut values = overrides.get();
            values[self.kind.override_index()] = self.previous;
            overrides.set(values);
        });
    }
}

#[cfg(test)]
static V8_EXECUTION_WATCHDOG_SERVICE_THREAD_STARTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_override_is_kind_scoped_and_restored() {
        let fallback = EXECUTION_TIMEOUT;
        assert_eq!(
            v8_execution_watchdog_timeout(V8ExecutionWatchdogKind::ScriptTurn, fallback),
            fallback
        );

        {
            let _outer = V8ExecutionWatchdog::override_timeout_for_test(
                V8ExecutionWatchdogKind::ScriptTurn,
                Duration::from_millis(500),
            );
            assert_eq!(
                v8_execution_watchdog_timeout(V8ExecutionWatchdogKind::ScriptTurn, fallback),
                Duration::from_millis(500)
            );
            assert_eq!(
                v8_execution_watchdog_timeout(V8ExecutionWatchdogKind::TimerCallback, fallback),
                fallback
            );
            {
                let _inner = V8ExecutionWatchdog::override_timeout_for_test(
                    V8ExecutionWatchdogKind::ScriptTurn,
                    Duration::from_millis(250),
                );
                assert_eq!(
                    v8_execution_watchdog_timeout(V8ExecutionWatchdogKind::ScriptTurn, fallback),
                    Duration::from_millis(250)
                );
            }
            assert_eq!(
                v8_execution_watchdog_timeout(V8ExecutionWatchdogKind::ScriptTurn, fallback),
                Duration::from_millis(500)
            );
        }

        assert_eq!(
            v8_execution_watchdog_timeout(V8ExecutionWatchdogKind::ScriptTurn, fallback),
            fallback
        );
    }

    fn evaluate_script(isolate: &mut v8::OwnedIsolate, source: &str) -> Option<String> {
        let scope = std::pin::pin!(v8::HandleScope::new(isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let source = v8::String::new(scope, source)?;
        let script = v8::Script::compile(scope, source, None)?;
        let value = crate::script_execution::execute_compiled_script(scope, script).ok()?;
        Some(value.to_string(scope)?.to_rust_string_lossy(scope))
    }

    #[test]
    fn nested_callback_budget_cannot_hide_expired_outer_budget() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let source = v8::String::new(scope, "() => 42").unwrap();
        let script = v8::Script::compile(scope, source, None).unwrap();
        let callback = v8::Local::<v8::Function>::try_from(
            crate::script_execution::execute_compiled_script(scope, script).unwrap(),
        )
        .unwrap();
        let receiver = v8::undefined(scope).into();

        let outer =
            V8ExecutionWatchdog::begin_budget(scope, V8ExecutionWatchdogKind::LifecycleEvent);
        {
            V8ExecutionWatchdog::with_lifecycle_budget(scope, "inner callback", |scope| {
                let registration = outer.watchdog.registration.as_ref().unwrap();
                let V8ExecutionWatchdogRegistrationState::Armed(key) = *registration.state.lock()
                else {
                    panic!("outer callback watchdog must be armed");
                };
                registration.expire_if_armed(key);
                // Native cleanup may clear V8's flag before unwinding the
                // outer dispatch. The inner scope must still see its expiry.
                scope.cancel_terminate_execution();
                assert!(moli_v8_util::js::is_stopping(scope));
                assert!(matches!(
                    crate::script_execution::call_function(scope, callback, receiver, &[]),
                    Err(moli_v8_util::js::JsFailure::Terminated)
                ));
                Ok(())
            })
            .unwrap();
            assert!(moli_v8_util::js::is_stopping(scope));
        }
        assert!(outer.finish(scope).is_err());
        assert!(!moli_v8_util::js::is_stopping(scope));
        assert_eq!(
            crate::script_execution::call_function(scope, callback, receiver, &[])
                .unwrap()
                .int32_value(scope),
            Some(42)
        );
    }

    #[test]
    fn watchdog_retries_a_swallowed_termination_until_disarmed() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let watchdog = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::ScriptTurn,
            isolate.thread_safe_handle(),
            Duration::from_secs(30),
        );
        let registration = watchdog.registration.as_ref().unwrap().clone();
        let V8ExecutionWatchdogRegistrationState::Armed(key) = *registration.state.lock() else {
            panic!("watchdog must be armed");
        };
        registration.expire_if_armed(key);
        isolate.cancel_terminate_execution();
        assert!(
            evaluate_script(
                &mut isolate,
                "const end = Date.now() + 3000; while (Date.now() < end) {} 42"
            )
            .is_none()
        );
        assert_eq!(watchdog.disarm(), V8ExecutionWatchdogOutcome::TimedOut);
        // Even a retry already removed from the service queue is now stale.
        registration.expire_if_armed(key);
        assert_eq!(
            evaluate_script(&mut isolate, "6 * 7").as_deref(),
            Some("42")
        );
    }

    #[test]
    fn nested_native_waits_suspend_expiry_and_stale_deadlines_cannot_terminate_resumed_js() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let watchdog = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::ScriptTurn,
            isolate.thread_safe_handle(),
            Duration::from_millis(500),
        );
        let registration = watchdog.registration.as_ref().unwrap().clone();
        let V8ExecutionWatchdogRegistrationState::Armed(old_key) = *registration.state.lock()
        else {
            panic!("new registration must be armed");
        };
        let outer = V8ExecutionWatchdog::pause_for_native_wait();
        let inner = V8ExecutionWatchdog::pause_for_native_wait();
        let V8ExecutionWatchdogRegistrationState::Paused { remaining, depth } =
            *registration.state.lock()
        else {
            panic!("nested native waits must pause the registration");
        };
        assert_eq!(depth, 2);
        assert!(remaining < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(600));
        drop(outer);
        registration.expire_if_armed(old_key);
        assert_eq!(evaluate_script(&mut isolate, "1 + 1").as_deref(), Some("2"));
        let resume_started = Instant::now();
        drop(inner);
        let resume_finished = Instant::now();
        let V8ExecutionWatchdogRegistrationState::Armed(resumed_key) = *registration.state.lock()
        else {
            panic!("the last native wait must resume the registration");
        };
        assert!(resumed_key.deadline >= resume_started + remaining);
        assert!(resumed_key.deadline <= resume_finished + remaining);
        registration.expire_if_armed(old_key);
        assert_eq!(evaluate_script(&mut isolate, "1 + 1").as_deref(), Some("2"));
        assert!(
            evaluate_script(&mut isolate, "for (;;) {}").is_none(),
            "resumed JavaScript must still have a finite execution budget"
        );
        assert_eq!(watchdog.disarm(), V8ExecutionWatchdogOutcome::TimedOut);
    }

    #[test]
    fn dropping_a_paused_watchdog_cannot_rearm_it_after_the_wait() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let watchdog = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::ScriptTurn,
            isolate.thread_safe_handle(),
            Duration::from_millis(500),
        );
        let native_wait = V8ExecutionWatchdog::pause_for_native_wait();
        drop(watchdog);
        drop(native_wait);
        let mut next_isolate = v8::Isolate::new(Default::default());
        let next = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::ScriptTurn,
            next_isolate.thread_safe_handle(),
            Duration::from_millis(600),
        );
        assert!(evaluate_script(&mut next_isolate, "for (;;) {}").is_none());
        assert_eq!(next.disarm(), V8ExecutionWatchdogOutcome::TimedOut);
        drop(next_isolate);
        assert_eq!(evaluate_script(&mut isolate, "1 + 1").as_deref(), Some("2"));
    }

    #[test]
    fn native_wait_cannot_revive_an_expired_watchdog() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        for expired_before_wait in [true, false] {
            let watchdog = V8ExecutionWatchdog::arm(
                V8ExecutionWatchdogKind::ScriptTurn,
                isolate.thread_safe_handle(),
                Duration::from_secs(1),
            );
            let registration = watchdog.registration.as_ref().unwrap();
            let V8ExecutionWatchdogRegistrationState::Armed(key) = *registration.state.lock()
            else {
                panic!("new registration must be armed");
            };
            if expired_before_wait {
                registration.expire_if_armed(key);
            } else {
                // Model an expiry dequeued by the service but not yet
                // processed, so pause() must enforce the elapsed deadline.
                V8ExecutionWatchdogService::global().remove(key);
                thread::sleep(Duration::from_millis(1100));
            }
            let native_wait = V8ExecutionWatchdog::pause_for_native_wait();
            drop(native_wait);
            assert!(
                evaluate_script(&mut isolate, "1 + 1").is_none(),
                "an exhausted budget must still interrupt JS after the native wait"
            );
            assert_eq!(watchdog.disarm(), V8ExecutionWatchdogOutcome::TimedOut);
            assert_eq!(evaluate_script(&mut isolate, "1 + 1").as_deref(), Some("2"));
        }
    }

    #[test]
    fn repeated_registrations_share_one_process_service_thread() {
        crate::ensure_v8_for_test();
        let isolate = v8::Isolate::new(Default::default());
        let handle = isolate.thread_safe_handle();

        for _ in 0..256 {
            let watchdog = V8ExecutionWatchdog::arm(
                V8ExecutionWatchdogKind::ScriptTurn,
                handle.clone(),
                Duration::from_secs(1),
            );
            assert_eq!(watchdog.disarm(), V8ExecutionWatchdogOutcome::Completed);
        }

        assert_eq!(
            V8_EXECUTION_WATCHDOG_SERVICE_THREAD_STARTS.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "every V8 execution registration must reuse the process service"
        );
    }

    #[test]
    fn dropped_registration_cannot_late_terminate_its_exact_isolate() {
        crate::ensure_v8_for_test();

        let mut cancelled_isolate = v8::Isolate::new(Default::default());
        let cancelled_watchdog = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::ScriptTurn,
            cancelled_isolate.thread_safe_handle(),
            Duration::from_secs(1),
        );
        drop(cancelled_watchdog);

        // A second, deliberately non-terminating isolate advances the stable
        // service beyond the cancelled registration's former deadline without
        // relying on a sleep. Each registration retains its exact isolate
        // handle, so the second deadline must terminate only this isolate.
        let mut timed_out_isolate = v8::Isolate::new(Default::default());
        let timed_out_watchdog = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::ScriptTurn,
            timed_out_isolate.thread_safe_handle(),
            Duration::from_millis(1_250),
        );
        assert!(
            evaluate_script(&mut timed_out_isolate, "for (;;) {}").is_none(),
            "the deliberately non-terminating script must be interrupted"
        );
        assert_eq!(
            timed_out_watchdog.disarm(),
            V8ExecutionWatchdogOutcome::TimedOut
        );
        // `OwnedIsolate` instances enter V8 in stack order. Leave the inner
        // isolate before re-entering the older one below.
        drop(timed_out_isolate);

        assert_eq!(
            evaluate_script(&mut cancelled_isolate, "1 + 1").as_deref(),
            Some("2"),
            "a dropped registration must not leave a late termination request on its isolate"
        );
    }
}
