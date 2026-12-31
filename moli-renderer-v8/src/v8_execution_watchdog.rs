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

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

// Scripts, window timers and lifecycle dispatch share this wall-clock budget.
// Runaway-script tests select a short timeout with override_timeout_for_test.
const SLOW_EXECUTION_WARNING: Duration = Duration::from_secs(8);
const EXECUTION_TIMEOUT: Duration = Duration::from_secs(30);

// A native TryCatch may consume a termination before the outer V8 entry
// returns. Keep the owner responsible for stopping that entry until it exits.
pub(crate) const TERMINATION_RETRY_DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum V8ExecutionWatchdogKind {
    ScriptTurn,
    TimerCallback,
    LifecycleEvent,
}

#[cfg(test)]
impl V8ExecutionWatchdogKind {
    const fn override_index(self) -> usize {
        match self {
            Self::ScriptTurn => 0,
            Self::TimerCallback => 1,
            Self::LifecycleEvent => 2,
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static V8_EXECUTION_WATCHDOG_TIMEOUT_OVERRIDES:
        std::cell::Cell<[Option<Duration>; 3]> =
            const { std::cell::Cell::new([None, None, None]) };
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
struct V8ExecutionWatchdogRegistrationKey {
    deadline: Instant,
    sequence: u64,
}

enum V8ExecutionWatchdogRegistrationState {
    Armed { expires_at: Instant },
    Warned { _deadline: V8WatchdogDeadline },
    Completed,
    TimedOut { _retry: Option<V8WatchdogDeadline> },
}

struct V8ExecutionWatchdogRegistration {
    kind: V8ExecutionWatchdogKind,
    isolate: v8::IsolateHandle,
    state: Mutex<V8ExecutionWatchdogRegistrationState>,
}

impl V8ExecutionWatchdogRegistration {
    fn has_timed_out(&self) -> bool {
        matches!(
            *self.state.lock(),
            V8ExecutionWatchdogRegistrationState::TimedOut { .. }
        )
    }

    fn on_deadline(self: &Arc<Self>, now: Instant) {
        let mut state = self.state.lock();
        match *state {
            V8ExecutionWatchdogRegistrationState::Completed => return,
            V8ExecutionWatchdogRegistrationState::Armed { expires_at } if now < expires_at => {
                // Only slow turns need a second registration. A late warning
                // must never extend the original deadline.
                *state = V8ExecutionWatchdogRegistrationState::Warned {
                    _deadline: V8WatchdogDeadline::schedule_at(expires_at, self.clone()),
                };
                tracing::warn!(
                    target: "moli_v8_watchdog",
                    kind = ?self.kind,
                    threshold = ?SLOW_EXECUTION_WARNING,
                    "V8 execution is still running"
                );
                return;
            }
            _ => {}
        }

        // Keep the registration lock across the termination request. A
        // concurrent disarm therefore either wins before this call and makes
        // it unreachable, or observes TimedOut only after termination has
        // already been delivered and can safely cancel it.
        let target_was_live = self.isolate.terminate_execution();
        if !matches!(
            *state,
            V8ExecutionWatchdogRegistrationState::TimedOut { .. }
        ) {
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
                // `on_deadline()` holds this same lock until its
                // termination request has completed. Cancellation therefore
                // cannot be followed by a late termination from this
                // registration.
                let _ = self.isolate.cancel_terminate_execution();
                V8ExecutionWatchdogOutcome::TimedOut
            }
            V8ExecutionWatchdogRegistrationState::Armed { .. }
            | V8ExecutionWatchdogRegistrationState::Warned { .. }
            | V8ExecutionWatchdogRegistrationState::Completed => {
                V8ExecutionWatchdogOutcome::Completed
            }
        }
    }
}

/// Runs on the process watchdog thread without the service lock. A deadline
/// can already be in flight at cancellation, so recheck the owner's state.
pub(crate) trait V8WatchdogTask: Send + Sync {
    fn fire(self: Arc<Self>);
}

impl V8WatchdogTask for V8ExecutionWatchdogRegistration {
    fn fire(self: Arc<Self>) {
        self.on_deadline(Instant::now());
    }
}

pub(crate) struct V8WatchdogDeadline(V8ExecutionWatchdogRegistrationKey);

impl V8WatchdogDeadline {
    pub(crate) fn schedule(delay: Duration, task: Arc<dyn V8WatchdogTask>) -> Self {
        Self::schedule_at(Instant::now() + delay, task)
    }

    fn schedule_at(deadline: Instant, task: Arc<dyn V8WatchdogTask>) -> Self {
        Self(V8ExecutionWatchdogService::global().register(deadline, task))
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
        deadline: Instant,
        task: Arc<dyn V8WatchdogTask>,
    ) -> V8ExecutionWatchdogRegistrationKey {
        let key = {
            let mut state = self.shared.state.lock();
            let sequence = state.next_sequence;
            state.next_sequence = state
                .next_sequence
                .checked_add(1)
                .expect("V8 execution watchdog registration sequence exhausted");
            let key = V8ExecutionWatchdogRegistrationKey { deadline, sequence };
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
                break state.registrations.remove(&key);
            }
        };

        if let Some(registration) = registration {
            registration.fire();
        }
    }
}

pub(crate) struct V8ExecutionWatchdog {
    _deadline: V8WatchdogDeadline,
    registration: Option<Arc<V8ExecutionWatchdogRegistration>>,
    timeout: Duration,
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

impl V8ExecutionWatchdog {
    fn arm(kind: V8ExecutionWatchdogKind, isolate: v8::IsolateHandle, timeout: Duration) -> Self {
        #[cfg(test)]
        let timeout = v8_execution_watchdog_timeout(kind, timeout);
        let start = Instant::now();
        let expires_at = start + timeout;
        let registration = Arc::new(V8ExecutionWatchdogRegistration {
            kind,
            isolate,
            state: Mutex::new(V8ExecutionWatchdogRegistrationState::Armed { expires_at }),
        });
        Self {
            _deadline: V8WatchdogDeadline::schedule_at(
                expires_at.min(start + SLOW_EXECUTION_WARNING),
                registration.clone(),
            ),
            registration: Some(registration),
            timeout,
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
        let watchdog = Self::arm(kind, scope.thread_safe_handle(), EXECUTION_TIMEOUT);
        let timeout = watchdog.timeout;
        let (result, cleanup) = watchdog.with_callback_dispatch_budget(scope, dispatch);
        match watchdog.disarm() {
            V8ExecutionWatchdogOutcome::Completed => Ok(result),
            V8ExecutionWatchdogOutcome::TimedOut => {
                for finish in cleanup {
                    if moli_v8_util::js::is_stopping(scope) {
                        // A surrounding budget may have expired during unwind.
                        Self::after_timeout(scope, finish);
                    } else {
                        finish(scope);
                    }
                }
                Err(timeout)
            }
        }
    }

    pub(crate) fn with_script_budget<'s, 'i, T>(
        scope: &mut v8::PinScope<'s, 'i>,
        dispatch: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> T,
    ) -> Result<T, Duration> {
        Self::with_budget(scope, V8ExecutionWatchdogKind::ScriptTurn, dispatch)
    }

    #[cfg(test)]
    fn arm_lifecycle(scope: &v8::PinScope<'_, '_>) -> Self {
        Self::arm(
            V8ExecutionWatchdogKind::LifecycleEvent,
            scope.thread_safe_handle(),
            EXECUTION_TIMEOUT,
        )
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
    fn with_callback_dispatch_budget<'s, 'i, T>(
        &self,
        scope: &mut v8::PinScope<'s, 'i>,
        dispatch: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> T,
    ) -> (T, Vec<TimeoutCleanup>) {
        let slot = scope
            .get_slot::<CallbackDispatchWatchdogs>()
            .cloned()
            .unwrap_or_else(|| {
                moli_v8_util::js::install_isolate_termination_check(
                    scope,
                    Self::callback_dispatch_has_timed_out,
                );
                let slot = CallbackDispatchWatchdogs::default();
                scope.set_slot(slot.clone());
                slot
            });
        let registration = self.registration.as_ref().expect("armed callback watchdog");
        slot.borrow_mut().push(CallbackBudget {
            registration: Arc::clone(registration),
            cleanup: Vec::new(),
        });
        let pop = PopCallbackDispatchWatchdog(slot);
        let result = dispatch(scope);
        let mut stack = pop.0.borrow_mut();
        let budget = stack.last_mut().expect("dispatch owns its budget");
        (result, std::mem::take(&mut budget.cleanup))
    }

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

    fn callback_dispatch_has_timed_out(scope: &v8::PinScope<'_, '_>) -> bool {
        scope
            .get_slot::<CallbackDispatchWatchdogs>()
            .is_some_and(|slot| {
                slot.borrow()
                    .iter()
                    .any(|budget| budget.registration.has_timed_out())
            })
    }

    fn disarm(mut self) -> V8ExecutionWatchdogOutcome {
        self.disarm_inner()
    }

    fn disarm_inner(&mut self) -> V8ExecutionWatchdogOutcome {
        let Some(registration) = self.registration.take() else {
            return V8ExecutionWatchdogOutcome::Completed;
        };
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
    fn slow_execution_warns_without_extending_the_deadline_or_terminating_v8() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let watchdog = V8ExecutionWatchdog::arm(
            V8ExecutionWatchdogKind::TimerCallback,
            isolate.thread_safe_handle(),
            EXECUTION_TIMEOUT,
        );
        let registration = watchdog.registration.as_ref().unwrap().clone();
        let warning_at = watchdog._deadline.0.deadline;

        // Simulate the service waking up late without sleeping in the test.
        registration.on_deadline(warning_at + Duration::from_secs(1));
        let hard_deadline = match &*registration.state.lock() {
            V8ExecutionWatchdogRegistrationState::Warned { _deadline } => _deadline.0,
            _ => panic!("expected a pending termination deadline"),
        };
        assert_eq!(watchdog.timeout, Duration::from_secs(30));
        assert_eq!(hard_deadline.deadline - warning_at, Duration::from_secs(22));
        assert!(!registration.has_timed_out());
        assert_eq!(
            evaluate_script(&mut isolate, "6 * 7").as_deref(),
            Some("42")
        );
        assert_eq!(watchdog.disarm(), V8ExecutionWatchdogOutcome::Completed);

        // A termination already dequeued when the turn finished is stale.
        registration.on_deadline(hard_deadline.deadline);
        assert_eq!(evaluate_script(&mut isolate, "1 + 1").as_deref(), Some("2"));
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

        let outer = V8ExecutionWatchdog::arm_lifecycle(scope);
        outer.with_callback_dispatch_budget(scope, |scope| {
            V8ExecutionWatchdog::with_lifecycle_budget(scope, "inner callback", |scope| {
                outer
                    .registration
                    .as_ref()
                    .unwrap()
                    .on_deadline(Instant::now() + EXECUTION_TIMEOUT);
                // Native cleanup may clear V8's flag before unwinding the
                // outer dispatch. The inner scope must still see its expiry.
                scope.cancel_terminate_execution();
                assert!(V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope));
                assert!(matches!(
                    crate::script_execution::call_function(scope, callback, receiver, &[]),
                    Err(moli_v8_util::js::JsFailure::Terminated)
                ));
                Ok(())
            })
            .unwrap();
            assert!(V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope));
        });
        assert_eq!(outer.disarm(), V8ExecutionWatchdogOutcome::TimedOut);
        assert!(!V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope));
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
            EXECUTION_TIMEOUT,
        );
        let registration = watchdog.registration.as_ref().unwrap().clone();
        registration.on_deadline(watchdog._deadline.0.deadline);
        registration.on_deadline(Instant::now() + EXECUTION_TIMEOUT);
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
        registration.on_deadline(Instant::now() + EXECUTION_TIMEOUT);
        assert_eq!(
            evaluate_script(&mut isolate, "6 * 7").as_deref(),
            Some("42")
        );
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
