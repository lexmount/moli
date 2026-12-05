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

fn monotonic_epoch_duration() -> Duration {
    static START: OnceLock<(Instant, Duration)> = OnceLock::new();
    let (start, epoch_base) = START.get_or_init(|| {
        (
            Instant::now(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default(),
        )
    });
    epoch_base.saturating_add(start.elapsed())
}

pub fn monotonic_timestamp_seconds() -> f64 {
    monotonic_epoch_duration().as_secs_f64()
}

pub fn monotonic_timestamp_micros() -> u64 {
    monotonic_epoch_duration()
        .as_micros()
        .try_into()
        .unwrap_or(u64::MAX)
}

// High Resolution Time requires the default, non-isolated clock to expose
// no finer than 100 microseconds. Cross-origin-isolated realms expose
// a clock no finer than 5 microseconds.
pub const DOM_TIME_TICKS_PER_MILLISECOND: f64 = 10.0;
pub const CROSS_ORIGIN_ISOLATED_DOM_TIME_TICKS_PER_MILLISECOND: f64 = 200.0;

pub const fn dom_time_ticks_per_millisecond(cross_origin_isolated: bool) -> f64 {
    if cross_origin_isolated {
        CROSS_ORIGIN_ISOLATED_DOM_TIME_TICKS_PER_MILLISECOND
    } else {
        DOM_TIME_TICKS_PER_MILLISECOND
    }
}

pub fn coarsened_dom_time_millis(millis: f64) -> f64 {
    coarsened_dom_time_millis_at_resolution(millis, DOM_TIME_TICKS_PER_MILLISECOND)
}

pub fn coarsened_dom_time_millis_at_resolution(millis: f64, ticks_per_millisecond: f64) -> f64 {
    (millis * ticks_per_millisecond).floor() / ticks_per_millisecond
}

/// Convert a shared clock moment to a realm's relative high resolution time.
/// Coarsen moments before subtracting the origin so communicating realms use
/// the same clock buckets. Coarsening the relative duration gives each realm
/// a different phase and can reverse the reported order of nearby events.
pub fn relative_dom_time_millis(timestamp: f64, time_origin: f64) -> f64 {
    relative_dom_time_millis_at_resolution(timestamp, time_origin, DOM_TIME_TICKS_PER_MILLISECOND)
}

pub fn relative_dom_time_millis_at_resolution(
    timestamp: f64,
    time_origin: f64,
    ticks_per_millisecond: f64,
) -> f64 {
    (coarsened_dom_time_millis_at_resolution(timestamp, ticks_per_millisecond)
        - coarsened_dom_time_millis_at_resolution(time_origin, ticks_per_millisecond))
    .max(0.0)
}

/// Remaining time between two timestamps on the same relative DOM timeline.
/// Subtract in ticks so floating-point cancellation cannot expose sub-tick
/// residuals or change the precision of the remaining duration.
pub fn coarsened_dom_time_remaining_millis(deadline_millis: f64, now_millis: f64) -> f64 {
    let deadline_ticks = (deadline_millis * DOM_TIME_TICKS_PER_MILLISECOND).floor();
    let now_ticks = (now_millis * DOM_TIME_TICKS_PER_MILLISECOND).floor();
    (deadline_ticks - now_ticks).max(0.0) / DOM_TIME_TICKS_PER_MILLISECOND
}

pub fn dom_time_since_origin_millis(time_origin: f64) -> f64 {
    dom_time_since_origin_millis_at_resolution(time_origin, DOM_TIME_TICKS_PER_MILLISECOND)
}

pub fn dom_time_since_origin_millis_at_resolution(
    time_origin: f64,
    ticks_per_millisecond: f64,
) -> f64 {
    relative_dom_time_millis_at_resolution(unix_epoch_millis(), time_origin, ticks_per_millisecond)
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
        assert_eq!(coarsened_dom_time_millis(1.234_567), 1.2);
        assert_eq!(coarsened_dom_time_millis(1.299_999), 1.2);
        assert_eq!(coarsened_dom_time_millis(1.3), 1.3);
        assert_eq!(
            dom_time_since_origin_millis(unix_epoch_millis() + 1000.0),
            0.0
        );
    }

    #[test]
    fn dom_time_coarsening_uses_five_microseconds_in_isolated_realms() {
        let isolated = dom_time_ticks_per_millisecond(true);
        assert_eq!(
            coarsened_dom_time_millis_at_resolution(1.234_567, isolated),
            1.23
        );
        assert_eq!(
            coarsened_dom_time_millis_at_resolution(1.239_999, isolated),
            1.235
        );
        assert_eq!(coarsened_dom_time_millis_at_resolution(1.3, isolated), 1.3);
        assert_eq!(
            dom_time_ticks_per_millisecond(false),
            DOM_TIME_TICKS_PER_MILLISECOND
        );
    }

    #[test]
    fn shared_clock_coarsening_preserves_event_order_across_different_origins() {
        // Independently flooring relative durations used to put the later
        // event 80 microseconds before the earlier event on the shared clock.
        let worker_origin = 1000.09;
        let window_origin = 1200.01;
        let activation_end = 10000.199;
        let fetch_start = 10000.200;
        let worker_epoch = coarsened_dom_time_millis(worker_origin)
            + relative_dom_time_millis(activation_end, worker_origin);
        let window_epoch = coarsened_dom_time_millis(window_origin)
            + relative_dom_time_millis(fetch_start, window_origin);
        assert_eq!(worker_epoch, coarsened_dom_time_millis(activation_end));
        assert_eq!(window_epoch, coarsened_dom_time_millis(fetch_start));
        assert!(worker_epoch <= window_epoch);
    }

    #[test]
    fn relative_times_reconstruct_the_same_epoch_bucket_for_every_realm() {
        let epoch = 1_794_283_799_000.0;
        for fraction in [0.001, 0.049, 0.099, 0.101, 0.199] {
            let timestamp = epoch + 1000.0 + fraction;
            for origin in [epoch + 0.013, epoch + 50.089, epoch + 701.031] {
                assert_eq!(
                    coarsened_dom_time_millis(origin) + relative_dom_time_millis(timestamp, origin),
                    coarsened_dom_time_millis(timestamp)
                );
            }
        }
        assert_eq!(relative_dom_time_millis(20.01, 20.09), 0.0);
        assert_eq!(relative_dom_time_millis(19.0, 20.0), 0.0);
    }

    #[test]
    fn remaining_dom_time_uses_the_same_clock_buckets_as_performance_now() {
        let first =
            coarsened_dom_time_millis(24.381) + coarsened_dom_time_remaining_millis(74.331, 24.381);
        let next =
            coarsened_dom_time_millis(24.393) + coarsened_dom_time_remaining_millis(74.352, 24.393);
        assert_eq!(first, 74.3);
        assert_eq!(next, first);
        assert_eq!(coarsened_dom_time_remaining_millis(74.331, 24.414), 49.9);
    }

    #[test]
    fn remaining_dom_time_preserves_resolution_and_clamps_expired_deadlines() {
        assert_eq!(coarsened_dom_time_remaining_millis(1.3, 1.2), 0.1);
        assert_eq!(coarsened_dom_time_remaining_millis(1.31, 1.29), 0.1);
        assert_eq!(coarsened_dom_time_remaining_millis(1.39, 1.399), 0.0);
        assert_eq!(coarsened_dom_time_remaining_millis(1.3, 1.4), 0.0);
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
