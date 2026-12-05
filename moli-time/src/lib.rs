//! Shared browser clocks, timer scheduling, and timestamp formatting.
//! Date parsing, Intl and timezone rules belong to native V8/ICU.
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod timers;
pub use timers::{
    ReadyTimer, ReadyTimerHead, TimerId, TimerScheduleRange, TimerScheduleSnapshot, TimerScheduler,
};

/// Whether a task became runnable immediately or through deadline admission.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum TaskQueueKind {
    Immediate,
    Delayed,
}

/// Shared ready order for tasks entering an event loop's work queues.
pub fn next_task_enqueue_order() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn unix_epoch_millis() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn monotonic_epoch_anchor() -> &'static (Instant, Duration) {
    static START: OnceLock<(Instant, Duration)> = OnceLock::new();
    START.get_or_init(|| {
        (
            Instant::now(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default(),
        )
    })
}

fn monotonic_epoch_duration() -> Duration {
    let (start, epoch_base) = monotonic_epoch_anchor();
    epoch_base.saturating_add(start.elapsed())
}

/// Project a previously captured navigation start onto the same timeline
/// as performance.now(), even when it predates the first clock sample.
pub fn monotonic_epoch_millis_at(instant: Instant) -> f64 {
    let &(start, epoch_base) = monotonic_epoch_anchor();
    let epoch = if instant >= start {
        epoch_base.saturating_add(instant.duration_since(start))
    } else {
        epoch_base.saturating_sub(start.duration_since(instant))
    };
    epoch.as_secs_f64() * 1000.0
}

pub fn monotonic_timestamp_seconds() -> f64 {
    monotonic_epoch_duration().as_secs_f64()
}

/// Sample the process monotonic clock projected onto the Unix epoch.
pub fn monotonic_epoch_millis() -> f64 {
    monotonic_timestamp_seconds() * 1000.0
}

pub fn monotonic_timestamp_micros() -> u64 {
    monotonic_epoch_duration()
        .as_micros()
        .try_into()
        .unwrap_or(u64::MAX)
}

/// A realm's time origin and precision on the shared monotonic clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighResolutionClock {
    origin_epoch_millis: f64,
    cross_origin_isolated: bool,
}

impl HighResolutionClock {
    pub const fn new(origin_epoch_millis: f64, cross_origin_isolated: bool) -> Self {
        Self {
            origin_epoch_millis,
            cross_origin_isolated,
        }
    }

    /// The unexposed origin used for native timing samples.
    pub const fn origin_epoch_millis(self) -> f64 {
        self.origin_epoch_millis
    }

    pub const fn cross_origin_isolated(self) -> bool {
        self.cross_origin_isolated
    }

    pub fn time_origin_millis(self) -> f64 {
        self.ticks(self.origin_epoch_millis) / self.ticks_per_millisecond()
    }

    pub fn now_millis(self) -> f64 {
        self.relative_millis(monotonic_epoch_millis())
    }

    /// Convert a shared monotonic sample to a DOMHighResTimeStamp.
    pub fn relative_millis(self, epoch_millis: f64) -> f64 {
        self.elapsed_between(self.origin_epoch_millis, epoch_millis)
    }

    /// Project an elapsed duration measured from this clock's native origin.
    pub fn coarsen_elapsed_millis(self, elapsed_millis: f64) -> f64 {
        self.relative_millis(self.origin_epoch_millis + elapsed_millis)
    }

    pub fn remaining_millis(self, deadline_millis: f64, now_millis: f64) -> f64 {
        self.elapsed_between(now_millis, deadline_millis)
    }

    fn elapsed_between(self, start: f64, end: f64) -> f64 {
        // Subtract in ticks to keep the result on the same resolution grid.
        (self.ticks(end) - self.ticks(start)).max(0.0) / self.ticks_per_millisecond()
    }

    fn ticks(self, millis: f64) -> f64 {
        (millis * self.ticks_per_millisecond()).floor()
    }

    const fn ticks_per_millisecond(self) -> f64 {
        // High Resolution Time permits 5 μs for an isolated realm and 100 μs
        // for an ordinary realm. Each tier also applies to the exposed origin.
        if self.cross_origin_isolated {
            200.0
        } else {
            10.0
        }
    }
}

/// Formats HTML's fixed, locale-independent Document.lastModified surface.
/// The caller supplies the timestamp-sensitive offset from the native
/// environment. This crate does not carry a second timezone database.
pub fn format_document_last_modified_value(
    timestamp_ms: f64,
    offset_seconds: i32,
) -> Option<String> {
    let datetime = offset_datetime_from_unix_millis(timestamp_ms)?
        .to_offset(time::UtcOffset::from_whole_seconds(offset_seconds).ok()?);
    let month = u8::from(datetime.month());
    Some(format!(
        "{month:02}/{day:02}/{year:04} {hour:02}:{minute:02}:{second:02}",
        day = datetime.day(),
        year = datetime.year(),
        hour = datetime.hour(),
        minute = datetime.minute(),
        second = datetime.second(),
    ))
}

fn offset_datetime_from_unix_millis(timestamp_ms: f64) -> Option<time::OffsetDateTime> {
    if !timestamp_ms.is_finite() {
        return None;
    }
    let whole_millis = timestamp_ms.trunc();
    if whole_millis < i128::MIN as f64 || whole_millis > i128::MAX as f64 {
        return None;
    }
    // Multiplying an epoch-sized millisecond value by 1e6 in f64 first loses
    // precision (current dates are already around 1.7e18 nanoseconds). Split
    // the value before scaling so integral ECMAScript Date milliseconds remain
    // exact and only the sub-millisecond remainder is rounded.
    let whole_nanos = (whole_millis as i128).checked_mul(1_000_000)?;
    let fractional_nanos = ((timestamp_ms - whole_millis) * 1_000_000.0).round() as i128;
    time::OffsetDateTime::from_unix_timestamp_nanos(whole_nanos.checked_add(fractional_nanos)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_last_modified_formats_native_offsets_and_rejects_invalid_timestamps() {
        assert_eq!(
            format_document_last_modified_value(5_025_000.0, 28_800).as_deref(),
            Some("01/01/1970 09:23:45")
        );
        assert_eq!(
            format_document_last_modified_value(1_704_067_384_005.0, 0).as_deref(),
            Some("01/01/2024 00:03:04")
        );
        assert_eq!(format_document_last_modified_value(f64::NAN, 0), None);
        assert_eq!(format_document_last_modified_value(f64::INFINITY, 0), None);
    }

    #[test]
    fn dom_time_coarsening_uses_default_hundred_microsecond_resolution() {
        let clock = HighResolutionClock::new(1.27, false);
        assert_eq!(clock.time_origin_millis(), 1.2);
        assert_eq!(clock.relative_millis(1.299_999), 0.0);
        assert_eq!(clock.relative_millis(1.3), 0.1);
        assert_eq!(clock.relative_millis(1.1), 0.0);
    }

    #[test]
    fn dom_time_coarsening_uses_five_microseconds_in_isolated_realms() {
        let clock = HighResolutionClock::new(1.273, true);
        assert_eq!(clock.time_origin_millis(), 1.27);
        assert_eq!(clock.relative_millis(1.279_999), 0.005);
        assert_eq!(clock.coarsen_elapsed_millis(0.008), 0.01);
    }

    #[test]
    fn shared_clock_coarsening_preserves_event_order_across_different_origins() {
        // Independently flooring relative durations used to put the later
        // event 80 microseconds before the earlier event on the shared clock.
        let worker = HighResolutionClock::new(1000.09, false);
        let window = HighResolutionClock::new(1200.01, false);
        let activation_end = 10000.199;
        let fetch_start = 10000.200;
        let worker_epoch = worker.time_origin_millis() + worker.relative_millis(activation_end);
        let window_epoch = window.time_origin_millis() + window.relative_millis(fetch_start);
        assert_eq!(
            worker_epoch,
            HighResolutionClock::new(activation_end, false).time_origin_millis()
        );
        assert_eq!(
            window_epoch,
            HighResolutionClock::new(fetch_start, false).time_origin_millis()
        );
        assert!(worker_epoch <= window_epoch);
    }

    #[test]
    fn relative_times_reconstruct_the_same_epoch_bucket_for_every_realm() {
        let epoch = 1_794_283_799_000.0;
        for fraction in [0.001, 0.049, 0.099, 0.101, 0.199] {
            let timestamp = epoch + 1000.0 + fraction;
            for origin in [epoch + 0.013, epoch + 50.089, epoch + 701.031] {
                let clock = HighResolutionClock::new(origin, false);
                assert_eq!(
                    clock.time_origin_millis() + clock.relative_millis(timestamp),
                    HighResolutionClock::new(timestamp, false).time_origin_millis()
                );
            }
        }
        assert_eq!(
            HighResolutionClock::new(20.09, false).relative_millis(20.01),
            0.0
        );
        assert_eq!(
            HighResolutionClock::new(20.0, false).relative_millis(19.0),
            0.0
        );
    }

    #[test]
    fn remaining_dom_time_uses_the_same_clock_buckets_as_performance_now() {
        for isolated in [false, true] {
            let clock = HighResolutionClock::new(10.032, isolated);
            let deadline = 74.331;
            for now in [24.381, 24.393, 24.414] {
                let sum = clock.relative_millis(now) + clock.remaining_millis(deadline, now);
                assert!((sum - clock.relative_millis(deadline)).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn remaining_dom_time_preserves_resolution_and_clamps_expired_deadlines() {
        let clock = HighResolutionClock::new(0.0, false);
        assert_eq!(clock.remaining_millis(1.31, 1.29), 0.1);
        assert_eq!(clock.remaining_millis(1.39, 1.399), 0.0);
        let isolated = HighResolutionClock::new(0.0, true);
        assert_eq!(isolated.remaining_millis(1.31, 1.299), 0.015);
        assert_eq!(isolated.remaining_millis(1.3, 1.4), 0.0);
    }

    #[test]
    fn navigation_start_uses_the_same_epoch_on_either_side_of_the_clock_anchor() {
        let &(anchor, epoch) = monotonic_epoch_anchor();
        let delta = Duration::from_millis(250);
        for (start, expected) in [
            (anchor - delta, epoch - delta),
            (anchor + delta, epoch + delta),
        ] {
            assert_eq!(
                monotonic_epoch_millis_at(start),
                expected.as_secs_f64() * 1000.0
            );
        }
    }

    #[test]
    fn captured_instants_retain_their_elapsed_interval_across_the_epoch_anchor() {
        let &(anchor, _) = monotonic_epoch_anchor();
        let start = anchor - Duration::from_millis(32);
        let end = anchor + Duration::from_millis(68);
        let elapsed = monotonic_epoch_millis_at(end) - monotonic_epoch_millis_at(start);
        assert!((elapsed - 100.0).abs() < 0.001);
    }

    #[test]
    fn shared_monotonic_seconds_and_micros_use_the_same_epoch() {
        let seconds = monotonic_timestamp_seconds();
        let micros = monotonic_timestamp_micros();
        assert!(seconds > 0.0);
        assert!(micros > 0);
        assert!(((micros as f64 / 1_000_000.0) - seconds).abs() < 0.1);
    }
}
