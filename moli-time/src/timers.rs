use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::{Duration, Instant},
};

use crate::{TaskQueueKind, next_task_enqueue_order};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TimerId(u32);

impl TimerId {
    pub fn new(id: u32) -> Option<Self> {
        (id != 0).then_some(Self(id))
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

/// A scheduling-sequence boundary from which an exact timer range can be
/// recorded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimerScheduleSnapshot {
    next_sequence: u64,
}

/// A half-open scheduling-sequence range for timers queued during one owner
/// operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimerScheduleRange {
    inclusive_sequence: u64,
    exclusive_sequence: u64,
}

impl TimerScheduleRange {
    pub fn is_empty(self) -> bool {
        self.inclusive_sequence == self.exclusive_sequence
    }

    fn contains(self, sequence: u64) -> bool {
        self.inclusive_sequence <= sequence && sequence < self.exclusive_sequence
    }
}

#[derive(Debug)]
pub struct ReadyTimer<T> {
    pub id: TimerId,
    pub delay_ms: u64,
    pub payload: T,
    deadline: Instant,
    ready_at: Instant,
    sequence: u64,
}

impl<T> ReadyTimer<T> {
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadyTimerHead {
    pub id: TimerId,
    /// Original deadline used by the owner wake index.
    pub deadline: Instant,
    /// Time the timer entered its ready queue.
    pub ready_at: Instant,
    /// Enqueue sequence assigned on entry to the ready queue.
    pub order: u64,
    pub kind: TaskQueueKind,
}

type DeadlineKey = (Instant, u64);
type ReadyKey = (TaskQueueKind, u64);

#[derive(Clone, Copy, Debug)]
enum TimerLocation {
    Delayed(DeadlineKey),
    Ready(ReadyKey),
}

/// Deadlines and admitted timers have separate queues. The owner promotes
/// delayed timers at a task boundary, giving them their ready-queue order.
#[derive(Debug)]
pub struct TimerScheduler<T> {
    delayed: BTreeMap<DeadlineKey, ReadyTimer<T>>,
    ready: BTreeMap<ReadyKey, ReadyTimer<T>>,
    pending: HashMap<TimerId, TimerLocation>,
    // The owner deadline index also covers advertised timers. Promotion
    // changes their queue position without changing their wake deadline.
    pending_deadlines: BTreeSet<(Instant, TimerId)>,
    running: HashSet<TimerId>,
    cancelled_running: HashSet<TimerId>,
    next_id: u32,
    next_sequence: u64,
}

impl<T> Default for TimerScheduler<T> {
    fn default() -> Self {
        Self {
            delayed: BTreeMap::new(),
            ready: BTreeMap::new(),
            pending: HashMap::new(),
            pending_deadlines: BTreeSet::new(),
            running: HashSet::new(),
            cancelled_running: HashSet::new(),
            next_id: 1,
            next_sequence: 0,
        }
    }
}

impl<T> TimerScheduler<T> {
    // Internal timeouts such as AbortSignal.timeout accept 64-bit delays.
    // HTML timers apply their own argument conversion before scheduling.
    pub fn schedule_after(&mut self, payload: T, delay_ms: u64, now: Instant) -> TimerId {
        let id = self.allocate_id();
        let deadline = now + Duration::from_millis(delay_ms);
        let kind = if delay_ms == 0 {
            TaskQueueKind::Immediate
        } else {
            TaskQueueKind::Delayed
        };
        self.insert_timer(id, payload, delay_ms, deadline, kind);
        id
    }

    /// Queue a timer for admission at the next promotion of its deadline.
    /// This also defers timers with a nominal delay of zero.
    pub fn schedule_at(&mut self, payload: T, delay_ms: u64, deadline: Instant) -> TimerId {
        let id = self.allocate_id();
        self.insert_timer(id, payload, delay_ms, deadline, TaskQueueKind::Delayed);
        id
    }

    pub fn cancel(&mut self, id: TimerId) -> bool {
        let timer = match self.pending.remove(&id) {
            Some(TimerLocation::Delayed(key)) => self.delayed.remove(&key),
            Some(TimerLocation::Ready(key)) => self.ready.remove(&key),
            None => return self.running.contains(&id) && self.cancelled_running.insert(id),
        }
        .expect("the indexed timer is present");
        self.pending_deadlines.remove(&(timer.deadline, id));
        true
    }

    /// Remove a queued payload and release its resources immediately.
    /// An already running interval remains eligible for rescheduling.
    pub fn remove_pending(&mut self, id: TimerId) -> bool {
        self.pending.contains_key(&id) && self.cancel(id)
    }

    pub fn cancel_matching<F>(&mut self, mut predicate: F) -> usize
    where
        F: FnMut(&T) -> bool,
    {
        let before = self.pending.len();
        let mut keep = |timer: &ReadyTimer<T>| {
            if predicate(&timer.payload) {
                self.pending.remove(&timer.id);
                self.pending_deadlines.remove(&(timer.deadline, timer.id));
                false
            } else {
                true
            }
        };
        self.delayed.retain(|_, timer| keep(timer));
        self.ready.retain(|_, timer| keep(timer));
        before - self.pending.len()
    }

    pub fn active_payload(&self, id: TimerId) -> Option<&T> {
        let timer = match self.pending.get(&id)? {
            TimerLocation::Delayed(key) => self.delayed.get(key),
            TimerLocation::Ready(key) => self.ready.get(key),
        };
        timer.map(|timer| &timer.payload)
    }

    /// Promote all timers whose deadline has passed, in deadline order.
    /// Already-ready timers keep the order in which they entered that queue.
    pub fn promote_due(&mut self, now: Instant) {
        while self
            .delayed
            .first_key_value()
            .is_some_and(|(&(deadline, _), _)| deadline <= now)
        {
            let (_, timer) = self.delayed.pop_first().expect("the due timer is present");
            self.enqueue_ready(timer, now, TaskQueueKind::Delayed);
        }
    }

    pub fn take_next_ready(&mut self) -> Option<ReadyTimer<T>> {
        self.take_next_ready_matching(|_| true)
    }

    pub fn take_next_ready_matching<F>(&mut self, predicate: F) -> Option<ReadyTimer<T>>
    where
        F: FnMut(&T) -> bool,
    {
        let head = self.ready_head_matching(None, predicate)?;
        self.take_ready(head)
    }

    /// Claim one due timer from the recorded defer-script scheduling ranges.
    pub fn take_next_ready_from_schedule_ranges(
        &mut self,
        ranges: &[TimerScheduleRange],
        now: Instant,
    ) -> Option<ReadyTimer<T>> {
        self.take_next_ready_from_schedule_ranges_ranked(ranges, now, |_| 0u8)
    }

    pub fn take_next_ready_ranked<K: Ord>(
        &mut self,
        now: Instant,
        rank: impl FnMut(&T) -> Option<K>,
    ) -> Option<ReadyTimer<T>> {
        self.promote_due(now);
        let head = self.ready_head_ranked(None, rank)?;
        self.take_ready(head)
    }

    pub fn take_next_ready_from_schedule_ranges_ranked<K: Ord>(
        &mut self,
        ranges: &[TimerScheduleRange],
        now: Instant,
        mut rank: impl FnMut(&T) -> K,
    ) -> Option<ReadyTimer<T>> {
        self.promote_due(now);
        let head = self.ready_head_ranked_timer(None, |timer| {
            schedule_ranges_contain(ranges, timer.sequence).then(|| rank(&timer.payload))
        })?;
        self.take_ready(head)
    }

    pub fn ready_head_ranked<K: Ord>(
        &self,
        kind: Option<TaskQueueKind>,
        mut rank: impl FnMut(&T) -> Option<K>,
    ) -> Option<ReadyTimerHead> {
        self.ready_head_ranked_timer(kind, |timer| rank(&timer.payload))
    }

    fn ready_head_ranked_timer<K: Ord>(
        &self,
        kind: Option<TaskQueueKind>,
        mut rank: impl FnMut(&ReadyTimer<T>) -> Option<K>,
    ) -> Option<ReadyTimerHead> {
        self.ready
            .iter()
            .filter(|&(&(queue, _), _)| kind.is_none_or(|kind| queue == kind))
            .filter_map(|(&key, timer)| rank(timer).map(|rank| (key, timer, rank)))
            .max_by(|((_, left_order), _, left_rank), ((_, right_order), _, right_rank)| {
                left_rank.cmp(right_rank).then_with(|| right_order.cmp(left_order))
            })
            .map(|((kind, order), timer, _)| ReadyTimerHead {
                id: timer.id,
                deadline: timer.deadline,
                ready_at: timer.ready_at,
                order,
                kind,
            })
    }

    /// Claim the exact admission selected by the event loop.
    pub fn take_ready(&mut self, head: ReadyTimerHead) -> Option<ReadyTimer<T>> {
        let key = (head.kind, head.order);
        if self.ready.get(&key)?.id != head.id {
            return None;
        }
        let timer = self.ready.remove(&key)?;
        self.pending.remove(&timer.id);
        self.pending_deadlines.remove(&(timer.deadline, timer.id));
        self.running.insert(timer.id);
        Some(timer)
    }

    /// Read the oldest matching admission from one work queue, or from both.
    pub fn ready_head_matching(
        &self,
        kind: Option<TaskQueueKind>,
        mut predicate: impl FnMut(&T) -> bool,
    ) -> Option<ReadyTimerHead> {
        self.ready_head_matching_timer(kind, |timer| predicate(&timer.payload))
    }

    fn ready_head_matching_timer(
        &self,
        kind: Option<TaskQueueKind>,
        mut predicate: impl FnMut(&ReadyTimer<T>) -> bool,
    ) -> Option<ReadyTimerHead> {
        let mut first_matching = |kind| {
            self.ready
                .range((kind, 0)..=(kind, u64::MAX))
                .find(|(_, timer)| predicate(timer))
                .map(|(&(_, order), timer)| ReadyTimerHead {
                    id: timer.id,
                    deadline: timer.deadline,
                    ready_at: timer.ready_at,
                    order,
                    kind,
                })
        };
        match kind {
            Some(kind) => first_matching(kind),
            None => [TaskQueueKind::Immediate, TaskQueueKind::Delayed]
                .into_iter()
                .filter_map(first_matching)
                .min_by_key(|head| head.order),
        }
    }

    #[cfg(test)]
    fn peek_ready_matching(&self, predicate: impl FnMut(&T) -> bool) -> Option<(Instant, Instant)> {
        self.ready_head_matching(None, predicate)
            .map(|head| (head.deadline, head.ready_at))
    }

    pub fn has_ready_timer(&self) -> bool {
        !self.ready.is_empty()
    }

    /// Whether a live timer matches, including timers whose deadlines are in
    /// the future.
    pub fn has_pending_matching(&self, mut predicate: impl FnMut(&T) -> bool) -> bool {
        self.ready
            .values()
            .chain(self.delayed.values())
            .any(|timer| predicate(&timer.payload))
    }

    /// Check for a matching timer that can run now, including due delayed timers.
    pub fn has_due_matching(&self, now: Instant, mut predicate: impl FnMut(&T) -> bool) -> bool {
        self.ready
            .values()
            .chain(
                self.delayed
                    .range(..=(now, u64::MAX))
                    .map(|(_, timer)| timer),
            )
            .any(|timer| predicate(&timer.payload))
    }

    pub fn finish_running(&mut self, id: TimerId) {
        self.running.remove(&id);
        self.cancelled_running.remove(&id);
    }

    pub fn reschedule_running_at(
        &mut self,
        id: TimerId,
        payload: T,
        delay_ms: u64,
        deadline: Instant,
    ) -> bool {
        self.running.remove(&id);
        if self.cancelled_running.remove(&id) {
            return false;
        }
        self.insert_timer(id, payload, delay_ms, deadline, TaskQueueKind::Delayed);
        true
    }


    pub fn next_ready_deadline_matching(
        &self,
        now: Instant,
        mut predicate: impl FnMut(&T) -> bool,
    ) -> Option<Instant> {
        self.ready
            .values()
            .chain(self.delayed.range(..=(now, u64::MAX)).map(|(_, timer)| timer))
            .filter(|timer| predicate(&timer.payload))
            .map(|timer| timer.deadline)
            .min()
    }

    pub fn has_ready_from_schedule_ranges(
        &self,
        ranges: &[TimerScheduleRange],
        now: Instant,
    ) -> bool {
        self.ready.values().any(|timer| schedule_ranges_contain(ranges, timer.sequence))
            || self.delayed.range(..=(now, u64::MAX)).any(|(_, timer)| {
                schedule_ranges_contain(ranges, timer.sequence)
            })
    }

    pub fn schedule_snapshot(&self) -> TimerScheduleSnapshot {
        TimerScheduleSnapshot {
            next_sequence: self.next_sequence,
        }
    }

    pub fn schedule_range_since(&self, start: TimerScheduleSnapshot) -> TimerScheduleRange {
        TimerScheduleRange {
            inclusive_sequence: start.next_sequence,
            exclusive_sequence: self.next_sequence,
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending_deadlines
            .first()
            .map(|&(deadline, _)| deadline)
    }

    pub fn next_deadline_matching(&self, mut predicate: impl FnMut(&T) -> bool) -> Option<Instant> {
        self.ready
            .values()
            .chain(self.delayed.values())
            .filter(|timer| predicate(&timer.payload))
            .map(|timer| timer.deadline)
            .min()
    }

    pub fn ms_to_next(&self, now: Instant) -> Option<u64> {
        self.next_deadline().map(|deadline| {
            if deadline <= now {
                0
            } else {
                let duration = deadline.duration_since(now);
                let millis = duration.as_millis() as u64;
                millis.max(1)
            }
        })
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    fn insert_timer(
        &mut self,
        id: TimerId,
        payload: T,
        delay_ms: u64,
        deadline: Instant,
        kind: TaskQueueKind,
    ) {
        self.pending_deadlines.insert((deadline, id));
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        let timer = ReadyTimer {
            id,
            delay_ms,
            payload,
            deadline,
            ready_at: deadline,
            sequence,
        };
        match kind {
            TaskQueueKind::Immediate => self.enqueue_ready(timer, deadline, kind),
            TaskQueueKind::Delayed => {
                let key = (deadline, sequence);
                self.pending.insert(id, TimerLocation::Delayed(key));
                self.delayed.insert(key, timer);
            }
        }
    }

    fn enqueue_ready(&mut self, mut timer: ReadyTimer<T>, ready_at: Instant, kind: TaskQueueKind) {
        timer.ready_at = ready_at;
        let key = (kind, next_task_enqueue_order());
        self.pending.insert(timer.id, TimerLocation::Ready(key));
        self.ready.insert(key, timer);
    }

    /// Issue a timer handle for an API call that queues no callback.
    pub fn allocate_id(&mut self) -> TimerId {
        loop {
            let id = TimerId(self.next_id.max(1));
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if !self.pending.contains_key(&id) && !self.running.contains(&id) {
                return id;
            }
        }
    }
}

fn schedule_ranges_contain(ranges: &[TimerScheduleRange], sequence: u64) -> bool {
    ranges.iter().any(|range| range.contains(sequence))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_alive_observes_future_timers_but_not_canceled_or_other_payloads() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let id = scheduler.schedule_after("user", 60000, now);
        scheduler.schedule_after("internal", 60000, now);
        assert!(!scheduler.has_ready_timer());
        assert!(scheduler.has_pending_matching(|kind| *kind == "user"));
        assert!(scheduler.cancel(id));
        assert!(!scheduler.has_pending_matching(|kind| *kind == "user"));
        assert!(scheduler.has_pending_matching(|kind| *kind == "internal"));
    }

    #[test]
    fn timers_wait_until_their_deadline_in_every_ready_query() {
        let now = Instant::now();
        for delay_ms in [1, 2, 100] {
            for consume_matching in [false, true] {
                let mut scheduler = TimerScheduler::default();
                let id = scheduler.schedule_after("timer", delay_ms, now);
                let deadline = now + Duration::from_millis(delay_ms);

                for before_deadline in [now, deadline - Duration::from_nanos(1)] {
                    scheduler.promote_due(before_deadline);
                    assert!(!scheduler.has_ready_timer());
                    assert_eq!(scheduler.peek_ready_matching(|_| true), None);
                    assert!(scheduler.take_next_ready().is_none());
                    assert!(scheduler.take_next_ready_matching(|_| true).is_none());
                    assert_eq!(scheduler.next_deadline(), Some(deadline));
                    assert!(scheduler.ms_to_next(before_deadline).unwrap() > 0);
                    assert_eq!(scheduler.pending_count(), 1);
                }

                assert_eq!(scheduler.ms_to_next(deadline), Some(0));
                assert!(
                    !scheduler.has_ready_timer(),
                    "a due timer needs owner admission"
                );
                scheduler.promote_due(deadline);
                assert!(scheduler.has_ready_timer());
                assert_eq!(
                    scheduler.peek_ready_matching(|_| true),
                    Some((deadline, deadline))
                );
                assert_eq!(scheduler.ms_to_next(deadline), Some(0));
                let ready = if consume_matching {
                    scheduler.take_next_ready_matching(|_| true)
                } else {
                    scheduler.take_next_ready()
                }
                .unwrap();
                assert_eq!(ready.id, id);
                assert_eq!(ready.payload, "timer");
                scheduler.finish_running(id);
                assert_eq!(scheduler.pending_count(), 0);
            }
        }
    }

    #[test]
    fn ready_timers_fire_by_deadline_then_sequence() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let slow = scheduler.schedule_after("slow", 20, now);
        let first = scheduler.schedule_after("first", 10, now);
        let second = scheduler.schedule_after("second", 10, now);
        scheduler.promote_due(now + Duration::from_millis(10));

        let ready = scheduler
            .take_next_ready()
            .expect("first timer should be ready");
        assert_eq!(ready.id, first);
        assert_eq!(ready.payload, "first");
        scheduler.finish_running(ready.id);

        let ready = scheduler
            .take_next_ready()
            .expect("second timer should be ready");
        assert_eq!(ready.id, second);
        assert_eq!(ready.payload, "second");
        scheduler.finish_running(ready.id);

        assert!(scheduler.take_next_ready().is_none());

        scheduler.promote_due(now + Duration::from_millis(20));
        let ready = scheduler
            .take_next_ready()
            .expect("slow timer should be ready");
        assert_eq!(ready.id, slow);
        assert_eq!(ready.payload, "slow");
        scheduler.finish_running(ready.id);
    }

    #[test]
    fn overdue_delayed_timer_joins_behind_already_admitted_zero_delay_work() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let delayed = scheduler.schedule_after("delayed", 1, now);
        let immediate = scheduler.schedule_after("immediate", 0, now + Duration::from_millis(2));
        let admission = now + Duration::from_millis(3);

        scheduler.promote_due(admission);
        assert_eq!(
            scheduler.next_deadline(),
            Some(now + Duration::from_millis(1))
        );
        assert_eq!(scheduler.take_next_ready().unwrap().id, immediate);
        assert_eq!(
            scheduler.peek_ready_matching(|_| true),
            Some((now + Duration::from_millis(1), admission))
        );
        assert_eq!(scheduler.take_next_ready().unwrap().id, delayed);
    }

    #[test]
    fn long_timeouts_preserve_their_full_deadline() {
        let now = Instant::now();
        for delay_ms in [u64::from(u32::MAX) + 1, 9_007_199_254_740_991] {
            let mut scheduler = TimerScheduler::default();
            let id = scheduler.schedule_after("long", delay_ms, now);
            let deadline = now + Duration::from_millis(delay_ms);
            assert_eq!(scheduler.next_deadline(), Some(deadline));
            scheduler.promote_due(deadline - Duration::from_millis(1));
            assert!(scheduler.take_next_ready().is_none());
            scheduler.promote_due(deadline);
            let ready = scheduler.take_next_ready().unwrap();
            assert_eq!(ready.id, id);
            assert_eq!(ready.delay_ms, delay_ms);
            let next_deadline = deadline + Duration::from_millis(delay_ms);
            assert!(scheduler.reschedule_running_at(id, ready.payload, delay_ms, next_deadline));
            assert_eq!(scheduler.next_deadline(), Some(next_deadline));
            assert!(scheduler.cancel(id));
            assert_eq!(scheduler.pending_count(), 0);
        }
    }

    #[test]
    fn cancellation_skips_pending_timers() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let cancelled = scheduler.schedule_after("cancelled", 0, now);
        let kept = scheduler.schedule_after("kept", 0, now);

        scheduler.cancel(cancelled);

        let ready = scheduler
            .take_next_ready()
            .expect("kept timer should be ready");
        assert_eq!(ready.id, kept);
        assert_eq!(ready.payload, "kept");
        scheduler.finish_running(ready.id);
        assert!(scheduler.take_next_ready().is_none());
    }

    #[test]
    fn pending_removal_releases_payloads_and_updates_both_queues() {
        use std::rc::Rc;
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let payload = Rc::new(());
        let ready = scheduler.schedule_after(payload.clone(), 0, now);
        let delayed = scheduler.schedule_after(payload.clone(), 7, now);
        assert!(scheduler.remove_pending(ready));
        assert!(!scheduler.remove_pending(ready));
        assert_eq!(Rc::strong_count(&payload), 2);
        assert!(!scheduler.has_ready_timer());
        assert_eq!(
            scheduler.next_deadline(),
            Some(now + Duration::from_millis(7))
        );
        assert!(scheduler.remove_pending(delayed));
        assert_eq!(Rc::strong_count(&payload), 1);
        assert_eq!(scheduler.pending_count(), 0);
        assert_eq!(scheduler.next_deadline(), None);
    }

    #[test]
    fn late_pending_removal_does_not_cancel_interval_rearming() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let id = scheduler.schedule_after("tick", 0, now);
        let ready = scheduler.take_next_ready().unwrap();
        assert!(!scheduler.remove_pending(id));
        let next = now + Duration::from_millis(10);
        assert!(scheduler.reschedule_running_at(ready.id, ready.payload, 10, next));
        assert_eq!(scheduler.next_deadline(), Some(next));
        assert!(scheduler.remove_pending(id));
        assert_eq!(scheduler.next_deadline(), None);
    }

    #[test]
    fn cancel_while_running_prevents_interval_reschedule() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let interval = scheduler.schedule_after("tick", 0, now);

        let ready = scheduler
            .take_next_ready()
            .expect("interval should be ready");
        scheduler.cancel(interval);
        assert!(!scheduler.reschedule_running_at(
            ready.id,
            ready.payload,
            ready.delay_ms.max(1),
            now + Duration::from_millis(1)
        ));
        assert_eq!(scheduler.pending_count(), 0);
    }

    #[test]
    fn active_deadline_queries_ignore_cancelled_timers() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let cancelled = scheduler.schedule_after("cancelled", 5, now);
        let kept = scheduler.schedule_after("kept", 12, now);

        scheduler.cancel(cancelled);

        assert_eq!(
            scheduler.next_deadline(),
            Some(now + Duration::from_millis(12))
        );
        assert_eq!(
            scheduler.ms_to_next(now + Duration::from_millis(8)),
            Some(4)
        );
        assert_eq!(scheduler.pending_count(), 1);

        scheduler.promote_due(now + Duration::from_millis(12));
        let ready = scheduler
            .take_next_ready()
            .expect("kept timer should become ready");
        assert_eq!(ready.id, kept);
        scheduler.finish_running(ready.id);
    }

    #[test]
    fn matching_deadline_includes_future_timers_and_excludes_cancelled_and_running_timers() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let cancelled = scheduler.schedule_after("selected", 1, now);
        scheduler.schedule_after("other", 0, now);
        scheduler.schedule_after("selected", 10, now);
        scheduler.cancel(cancelled);
        assert_eq!(scheduler.next_deadline(), Some(now));
        assert_eq!(
            scheduler.next_deadline_matching(|payload| *payload == "selected"),
            Some(now + Duration::from_millis(10))
        );
        let running = scheduler
            .take_next_ready_matching(now + Duration::from_millis(10), |payload| {
                *payload == "selected"
            })
            .expect("selected timer should become runnable");
        assert_eq!(
            scheduler.next_deadline_matching(|payload| *payload == "selected"),
            None
        );
        scheduler.finish_running(running.id);
    }

    #[test]
    fn matching_ready_deadline_observes_selection_and_cancelled_timers() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let cancelled = scheduler.schedule_after("cancelled", 0, now);
        scheduler.schedule_after("skipped", 0, now);
        scheduler.schedule_after("selected", 1, now);
        scheduler.cancel(cancelled);

        assert_eq!(
            scheduler.peek_ready_matching(|payload| *payload == "selected"),
            None
        );
        let deadline = now + Duration::from_millis(1);
        scheduler.promote_due(deadline);
        assert_eq!(
            scheduler.peek_ready_matching(|payload| *payload == "selected"),
            Some((deadline, deadline))
        );
    }

    #[test]
    fn matching_ready_deadline_does_not_admit_a_future_timer() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        scheduler.schedule_after("earlier", 2, now);
        scheduler.schedule_after("selected", 1, now + Duration::from_micros(1_500));
        let before_selected = now + Duration::from_micros(2_499);
        scheduler.promote_due(before_selected);
        assert!(scheduler.has_ready_timer());
        assert_eq!(
            scheduler.peek_ready_matching(|payload| *payload == "selected"),
            None
        );
        assert!(
            scheduler
                .take_next_ready_matching(|payload| *payload == "selected")
                .is_none()
        );
        let deadline = now + Duration::from_micros(2_500);
        scheduler.promote_due(deadline);
        assert_eq!(
            scheduler.peek_ready_matching(|payload| *payload == "selected"),
            Some((deadline, deadline))
        );
    }

    #[test]
    fn ms_to_next_rounds_future_submillisecond_deadline_up() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        scheduler.schedule_after("soon", 1, now);

        assert_eq!(
            scheduler.ms_to_next(now + Duration::from_micros(500)),
            Some(1),
            "future timer deadlines must not be reported as immediate"
        );
        assert_eq!(
            scheduler.ms_to_next(now + Duration::from_millis(1)),
            Some(0)
        );
    }

    #[test]
    fn absolute_timers_wait_for_promotion_even_with_zero_delay() {
        let start = Instant::now();
        let deadline = start + Duration::from_millis(1);
        let mut scheduler = TimerScheduler::default();
        let interval = scheduler.schedule_at("interval", 0, deadline);
        let earlier = scheduler.schedule_at("earlier", 1, start);
        assert!(scheduler.take_next_ready().is_none());

        scheduler.promote_due(deadline);
        assert_eq!(scheduler.take_next_ready().unwrap().id, earlier);
        scheduler.finish_running(earlier);
        let timer = scheduler.take_next_ready().unwrap();
        assert_eq!(timer.id, interval);

        let nested = scheduler.schedule_at("nested", 0, deadline);
        assert!(scheduler.reschedule_running_at(interval, timer.payload, 0, deadline));
        assert_eq!(scheduler.next_deadline(), Some(deadline));
        assert!(scheduler.take_next_ready().is_none());

        scheduler.promote_due(deadline);
        assert_eq!(scheduler.take_next_ready().unwrap().id, nested);
        assert_eq!(scheduler.take_next_ready().unwrap().id, interval);
    }

    #[test]
    fn rescheduled_short_timer_waits_for_its_new_deadline() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let id = scheduler.schedule_after("tick", 1, now);
        let first_deadline = now + Duration::from_millis(1);
        scheduler.promote_due(first_deadline);
        let ready = scheduler.take_next_ready().unwrap();
        let next_deadline = first_deadline + Duration::from_millis(1);
        assert!(scheduler.reschedule_running_at(id, ready.payload, 1, next_deadline));

        for before_deadline in [first_deadline, next_deadline - Duration::from_nanos(1)] {
            scheduler.promote_due(before_deadline);
            assert!(!scheduler.has_ready_timer());
            assert!(scheduler.take_next_ready().is_none());
            assert_eq!(scheduler.next_deadline(), Some(next_deadline));
        }
        scheduler.promote_due(next_deadline);
        let ready = scheduler.take_next_ready().unwrap();
        assert_eq!(ready.id, id);
        assert_eq!(ready.payload, "tick");
        scheduler.finish_running(id);
        assert_eq!(scheduler.pending_count(), 0);
    }

    #[test]
    fn matching_ready_timer_preserves_other_ready_timers() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let first = scheduler.schedule_after("first", 0, now);
        let selected = scheduler.schedule_after("selected", 0, now);
        let second = scheduler.schedule_after("second", 0, now);

        assert_eq!(
            scheduler.peek_ready_matching(|payload| *payload == "selected"),
            Some((now, now))
        );
        let ready = scheduler
            .take_next_ready_matching(|payload| *payload == "selected")
            .expect("selected timer should be ready");
        assert_eq!(ready.id, selected);
        assert_eq!(ready.payload, "selected");
        scheduler.finish_running(ready.id);

        let ready = scheduler
            .take_next_ready()
            .expect("first timer should remain pending");
        assert_eq!(ready.id, first);
        assert_eq!(ready.payload, "first");
        scheduler.finish_running(ready.id);

        let ready = scheduler
            .take_next_ready()
            .expect("second timer should remain pending");
        assert_eq!(ready.id, second);
        assert_eq!(ready.payload, "second");
        scheduler.finish_running(ready.id);
    }

    #[test]
    fn matching_ready_timer_skips_many_without_reordering_remaining_timers() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let first = scheduler.schedule_after("first", 0, now);
        let skipped = (0..64)
            .map(|_| scheduler.schedule_after("skipped", 0, now))
            .collect::<Vec<_>>();
        let selected = scheduler.schedule_after("selected", 0, now);

        let ready = scheduler
            .take_next_ready_matching(|payload| *payload == "selected")
            .expect("selected timer should be ready after skipped timers");
        assert_eq!(ready.id, selected);
        assert_eq!(ready.payload, "selected");
        scheduler.finish_running(ready.id);

        let ready = scheduler
            .take_next_ready()
            .expect("first timer should remain first after matching drain");
        assert_eq!(ready.id, first);
        assert_eq!(ready.payload, "first");
        scheduler.finish_running(ready.id);

        for skipped_id in skipped {
            let ready = scheduler
                .take_next_ready()
                .expect("skipped timer should remain pending");
            assert_eq!(ready.id, skipped_id);
            assert_eq!(ready.payload, "skipped");
            scheduler.finish_running(ready.id);
        }
    }

    #[test]
    fn schedule_ranges_select_only_timers_queued_inside_owner_operations() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let earlier = scheduler.schedule_after("earlier", 0, now);
        let first_start = scheduler.schedule_snapshot();
        let first = scheduler.schedule_after("first", 0, now);
        let first_range = scheduler.schedule_range_since(first_start);
        let between = scheduler.schedule_after("between", 0, now);
        let second_start = scheduler.schedule_snapshot();
        let second = scheduler.schedule_after("second", 0, now);
        let second_range = scheduler.schedule_range_since(second_start);
        let later = scheduler.schedule_after("later", 0, now);
        let ranges = [first_range, second_range];

        assert!(scheduler.has_ready_from_schedule_ranges(&ranges, now));
        for (expected_id, expected_payload) in [(first, "first"), (second, "second")] {
            let ready = scheduler
                .take_next_ready_from_schedule_ranges(&ranges, now)
                .expect("timer scheduled inside an owner range should be ready");
            assert_eq!(ready.id, expected_id);
            assert_eq!(ready.payload, expected_payload);
            scheduler.finish_running(ready.id);
        }

        assert!(!scheduler.has_ready_from_schedule_ranges(&ranges, now));
        assert!(
            scheduler
                .take_next_ready_from_schedule_ranges(&ranges, now)
                .is_none(),
            "timers outside the owner ranges must remain for later task turns"
        );
        for (expected_id, expected_payload) in
            [(earlier, "earlier"), (between, "between"), (later, "later")]
        {
            let ready = scheduler
                .take_next_ready()
                .expect("timer outside the ranges should remain in the ordinary queue");
            assert_eq!(ready.id, expected_id);
            assert_eq!(ready.payload, expected_payload);
            scheduler.finish_running(ready.id);
        }
    }

    #[test]
    fn interval_rescheduled_after_range_is_not_drained_twice() {
        let now = Instant::now();
        let mut scheduler = TimerScheduler::default();
        let start = scheduler.schedule_snapshot();
        let interval = scheduler.schedule_after("tick", 0, now);
        let range = scheduler.schedule_range_since(start);

        let ready = scheduler
            .take_next_ready_from_schedule_ranges(&[range], now)
            .expect("initial interval task should belong to the range");
        assert_eq!(ready.id, interval);
        assert!(scheduler.reschedule_running_after(ready.id, ready.payload, 1, now));

        assert!(
            scheduler
                .take_next_ready_from_schedule_ranges(&[range], now + Duration::from_millis(1),)
                .is_none(),
            "an interval's newly scheduled task must not re-enter the closed range"
        );
        let ready = scheduler
            .take_next_ready()
            .expect("rescheduled interval should remain in the ordinary queue");
        assert_eq!(ready.id, interval);
        scheduler.finish_running(ready.id);
    }
}
