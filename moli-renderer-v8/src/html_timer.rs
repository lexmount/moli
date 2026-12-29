use std::time::{Duration, Instant};

/// The nesting level and repetition mode of an HTML timer task.
#[derive(Clone, Copy)]
pub(crate) struct HtmlTimerTask {
    nesting_level: u8,
    repeating: bool,
}

impl HtmlTimerTask {
    fn schedule(parent: Option<Self>, delay_ms: u64, repeating: bool) -> (Self, u64) {
        let nesting_level = parent.map_or(0, |task| task.nesting_level);
        let delay_ms = if nesting_level > 5 {
            delay_ms.max(4)
        } else {
            delay_ms
        };
        (
            Self {
                nesting_level: nesting_level.saturating_add(1),
                repeating,
            },
            delay_ms,
        )
    }

    pub(crate) fn repeat(self, delay_ms: u64) -> Option<(Self, u64)> {
        self.repeating
            .then(|| Self::schedule(Some(self), delay_ms, true))
    }
}

pub(crate) fn next_interval_deadline(
    previous_deadline: Instant,
    dispatched_at: Instant,
    previous_delay_ms: u64,
    delay_ms: u64,
) -> Instant {
    let period = Duration::from_millis(delay_ms);
    if delay_ms != previous_delay_ms || period.is_zero() {
        return dispatched_at + period;
    }

    // Use Blink's 5% lead time to skip an imminent tick when dispatch is late.
    let elapsed = dispatched_at.saturating_duration_since(previous_deadline) + period / 20;
    let next_tick = elapsed.as_nanos().next_multiple_of(period.as_nanos());
    previous_deadline + Duration::from_nanos_u128(next_tick)
}

/// A Window and its same-agent realms use the same running task.
struct RunningHtmlTimerTask(Option<HtmlTimerTask>);

pub(crate) fn schedule_html_timer(
    scope: &mut v8::PinScope<'_, '_>,
    delay_ms: u64,
    repeating: bool,
) -> (HtmlTimerTask, u64) {
    let parent = scope
        .get_slot::<RunningHtmlTimerTask>()
        .and_then(|current| current.0)
        .filter(|_| {
            // Some native entries can perform a nested checkpoint. Timers
            // scheduled by its microtasks begin at the top-level nesting.
            scope
                .get_current_context()
                .get_microtask_queue()
                .is_none_or(|queue| !queue.is_running_microtasks())
        });
    HtmlTimerTask::schedule(parent, delay_ms, repeating)
}

pub(crate) fn with_html_timer_task<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    task: Option<HtmlTimerTask>,
    operation: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let previous = if let Some(current) = scope.get_slot_mut::<RunningHtmlTimerTask>() {
        std::mem::replace(&mut current.0, task)
    } else if task.is_some() {
        scope.set_slot(RunningHtmlTimerTask(task));
        None
    } else {
        return operation(scope);
    };
    let restore = RestoreHtmlTimerTask { scope, previous };
    operation(restore.scope)
}

struct RestoreHtmlTimerTask<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    previous: Option<HtmlTimerTask>,
}

impl Drop for RestoreHtmlTimerTask<'_, '_, '_> {
    fn drop(&mut self) {
        self.scope
            .get_slot_mut::<RunningHtmlTimerTask>()
            .expect("an HTML timer task scope owns its isolate slot")
            .0 = self.previous;
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use super::*;

    #[test]
    fn html_timer_clamps_short_delays_after_six_task_levels() {
        let mut parent = None;
        for expected in [0, 0, 0, 0, 0, 0, 4, 4] {
            let (task, delay) = HtmlTimerTask::schedule(parent, 0, false);
            assert_eq!(delay, expected);
            assert!(task.repeat(delay).is_none());
            parent = Some(task);
        }
        assert_eq!(HtmlTimerTask::schedule(parent, 8, false).1, 8);
        assert_eq!(HtmlTimerTask::schedule(None, 1, false).1, 1);
    }

    #[test]
    fn html_timer_applies_the_same_nesting_limit_to_interval_repetition() {
        let (mut task, mut delay) = HtmlTimerTask::schedule(None, 1, true);
        assert_eq!(delay, 1);
        for expected in [1, 1, 1, 1, 1, 4, 4] {
            (task, delay) = task.repeat(delay).unwrap();
            assert_eq!(delay, expected);
        }
    }

    #[test]
    fn html_interval_keeps_its_phase_through_callback_work_and_late_dispatch() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut deadline = at(16);
        let mut available_at = start;

        for (dispatched_ms, callback_ms, next_ms) in [
            (16, 10, 32),
            (32, 10, 48),
            (48, 10, 64),
            (64, 42, 80),
            (106, 10, 112),
            (116, 10, 128),
        ] {
            let dispatched_at = available_at.max(deadline);
            assert_eq!(dispatched_at, at(dispatched_ms));
            deadline = next_interval_deadline(deadline, dispatched_at, 16, 16);
            assert_eq!(deadline, at(next_ms));
            available_at = dispatched_at + Duration::from_millis(callback_ms);
        }

        // A late Page or Worker turn can skip a tick that is about to expire.
        let almost_next_tick = at(143) + Duration::from_micros(500);
        assert_eq!(
            next_interval_deadline(at(128), almost_next_tick, 16, 16),
            at(160),
        );
    }

    #[test]
    fn html_interval_restarts_the_phase_when_nesting_changes_its_period() {
        let first = Instant::now();
        let dispatched_at = first + Duration::from_micros(1500);
        let (mut task, _) = HtmlTimerTask::schedule(None, 1, true);
        for _ in 0..5 {
            task = task.repeat(1).unwrap().0;
        }
        let (_, clamped_delay_ms) = task.repeat(1).unwrap();
        assert_eq!(clamped_delay_ms, 4);
        assert_eq!(
            next_interval_deadline(first, dispatched_at, 1, clamped_delay_ms),
            dispatched_at + Duration::from_millis(4),
        );
        assert_eq!(
            next_interval_deadline(first, dispatched_at, 0, 0),
            dispatched_at
        );
    }

    #[test]
    fn html_timer_microtasks_start_with_fresh_nesting() {
        struct MicrotaskDelay(u64);

        fn record_delay<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            _args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'s>,
        ) {
            let (_, delay_ms) = schedule_html_timer(scope, 0, false);
            scope.set_slot(MicrotaskDelay(delay_ms));
        }

        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let microtask = v8::Function::new(scope, record_delay).unwrap();
        let mut parent = None;
        for _ in 0..6 {
            parent = Some(HtmlTimerTask::schedule(parent, 0, false).0);
        }

        with_html_timer_task(scope, parent, |scope| {
            assert_eq!(schedule_html_timer(scope, 0, false).1, 4);
            scope.enqueue_microtask(microtask);
            moli_v8_util::js::pending::checkpoint(scope).unwrap();
            assert_eq!(
                scope.get_slot::<MicrotaskDelay>().map(|delay| delay.0),
                Some(0)
            );
            assert_eq!(schedule_html_timer(scope, 0, false).1, 4);
        });
        assert_eq!(schedule_html_timer(scope, 0, false).1, 0);
    }
}
