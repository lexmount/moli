use std::time::{Duration, Instant};

pub(crate) fn signed_seconds(left: Instant, right: Instant) -> f64 {
    if left >= right {
        left.duration_since(right).as_secs_f64()
    } else {
        -right.duration_since(left).as_secs_f64()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimationPhase {
    Before,
    Active,
    After,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SamplingMode {
    Presentation,
    CommitStyles,
}

/// Playback progress before applying the host's parsed timing function.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectProgress {
    pub fraction: f64,
    pub before: bool,
    pub iteration: f64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EffectDuration {
    #[default]
    Auto,
    Finite(Duration),
    Infinite,
}

impl EffectDuration {
    pub fn from_seconds(seconds: f64) -> Self {
        if seconds == f64::INFINITY {
            Self::Infinite
        } else {
            Self::Finite(duration(seconds))
        }
    }

    pub fn finite(self) -> Option<Duration> {
        match self {
            Self::Auto => Some(Duration::ZERO),
            Self::Finite(value) => Some(value),
            Self::Infinite => None,
        }
    }

    pub fn seconds(self) -> f64 {
        self.finite()
            .map_or(f64::INFINITY, |value| value.as_secs_f64())
    }
}

impl From<Duration> for EffectDuration {
    fn from(value: Duration) -> Self {
        Self::Finite(value)
    }
}

/// Timing specified by an effect. Playback uses these values through the
/// current association, so moving an effect does not copy its timing.
#[derive(Clone, Debug)]
pub struct EffectTiming {
    pub delay: CssTime,
    pub end_delay: CssTime,
    pub duration: EffectDuration,
    pub iterations: f64,
    pub iteration_start: f64,
    pub fill: FillMode,
    pub direction: PlaybackDirection,
}

impl Default for EffectTiming {
    fn default() -> Self {
        Self {
            delay: CssTime::default(),
            end_delay: CssTime::default(),
            duration: EffectDuration::Auto,
            iterations: 1.0,
            iteration_start: 0.0,
            fill: FillMode::Auto,
            direction: PlaybackDirection::Normal,
        }
    }
}

impl AsRef<EffectTiming> for EffectTiming {
    fn as_ref(&self) -> &EffectTiming {
        self
    }
}

impl EffectTiming {
    pub fn active_duration(&self) -> Option<Duration> {
        if self.iterations == 0.0 {
            return Some(Duration::ZERO);
        }
        active_duration(self.duration.finite()?, self.iterations)
    }

    pub fn end_time(&self) -> f64 {
        (self.end_delay.seconds()
            + self.delay.seconds()
            + self
                .active_duration()
                .map_or(f64::INFINITY, |v| v.as_secs_f64()))
        .max(0.0)
    }

    pub(crate) fn phase_boundaries(&self) -> (f64, f64) {
        let end = self.end_time();
        let before = self.delay.seconds().min(end).max(0.0);
        let after = (self.delay.seconds()
            + self
                .active_duration()
                .map_or(f64::INFINITY, |v| v.as_secs_f64()))
        .min(end)
        .max(0.0);
        (before, after)
    }

    pub(crate) fn active_elapsed(&self, local: f64) -> Duration {
        duration(local - self.delay.seconds()).min(self.active_duration().unwrap_or(Duration::MAX))
    }

    pub(crate) fn fills(&self, phase: AnimationPhase) -> bool {
        match phase {
            AnimationPhase::Before => matches!(self.fill, FillMode::Backwards | FillMode::Both),
            AnimationPhase::Active => true,
            AnimationPhase::After => matches!(self.fill, FillMode::Forwards | FillMode::Both),
        }
    }

    pub(crate) fn progress_at(
        &self,
        local: f64,
        rate: f64,
        mode: SamplingMode,
    ) -> Option<EffectProgress> {
        let (before, after) = self.phase_boundaries();
        let phase = if mode == SamplingMode::CommitStyles
            && (compare_time(local, before).is_eq() || compare_time(local, after).is_eq())
        {
            AnimationPhase::Active
        } else {
            phase_at(local, (before, after), rate)
        };
        if !self.fills(phase) {
            return None;
        }
        let (index, mut progress) = self.iteration_position(phase, self.active_elapsed(local));
        let reverse = match self.direction {
            PlaybackDirection::Normal => false,
            PlaybackDirection::Reverse => true,
            PlaybackDirection::Alternate => index % 2.0 >= 1.0,
            PlaybackDirection::AlternateReverse => index % 2.0 < 1.0,
        };
        if reverse {
            progress = 1.0 - progress;
        }
        Some(EffectProgress {
            fraction: progress,
            before: (phase == AnimationPhase::Before && !reverse)
                || (phase == AnimationPhase::After && reverse),
            iteration: index,
        })
    }

    pub(crate) fn iteration_position(
        &self,
        phase: AnimationPhase,
        elapsed: Duration,
    ) -> (f64, f64) {
        let duration = self.duration.seconds();
        let at_end = phase != AnimationPhase::Before && self.active_duration() == Some(elapsed);
        let overall = self.iteration_start
            + if duration == 0.0 {
                if phase == AnimationPhase::Before {
                    0.0
                } else {
                    self.iterations
                }
            } else if at_end {
                // Use the authored count at the resolved end. Dividing two
                // rounded times can put an exact endpoint in the next loop.
                self.iterations
            } else {
                elapsed.as_secs_f64() / duration
            };
        let nearest = overall.round();
        let overall =
            if !at_end && !elapsed.is_zero() && self.iteration_elapsed(nearest) == Some(elapsed) {
                nearest
            } else {
                overall
            };
        let mut progress = if overall.is_infinite() {
            self.iteration_start.fract()
        } else {
            overall.fract()
        };
        if at_end && self.iterations != 0.0 && progress == 0.0 {
            progress = 1.0;
        }
        let iteration = if phase == AnimationPhase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if progress == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        (iteration, progress)
    }

    pub(crate) fn iteration_elapsed(&self, iteration: f64) -> Option<Duration> {
        let duration = self.duration.finite()?;
        Duration::try_from_secs_f64((iteration - self.iteration_start) * duration.as_secs_f64())
            .ok()
    }
}

pub(crate) fn phase_at(local: f64, (before, after): (f64, f64), rate: f64) -> AnimationPhase {
    let before_order = compare_time(local, before);
    let after_order = compare_time(local, after);
    if before_order.is_lt() || (before_order.is_eq() && rate < 0.0) {
        AnimationPhase::Before
    } else if after_order.is_gt() || (after_order.is_eq() && rate >= 0.0) {
        AnimationPhase::After
    } else {
        AnimationPhase::Active
    }
}
// Deadline resolution is nanoseconds. Comparing finite boundaries at that
// resolution avoids a floating subtraction landing just above a reverse
// boundary. Infinite and out-of-Duration-range times retain their real order.
pub(crate) fn compare_time(left: f64, right: f64) -> std::cmp::Ordering {
    let limit = Duration::MAX.as_secs_f64();
    if left.is_finite()
        && right.is_finite()
        && left.abs() < limit
        && right.abs() < limit
        && let (Some(left), Some(right)) =
            (CssTime::from_seconds(left), CssTime::from_seconds(right))
    {
        return left.cmp(&right);
    }
    left.total_cmp(&right)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PlaybackDirection {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl PlaybackDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Reverse => "reverse",
            Self::Alternate => "alternate",
            Self::AlternateReverse => "alternate-reverse",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FillMode {
    #[default]
    Auto,
    None,
    Backwards,
    Forwards,
    Both,
}

impl FillMode {
    pub fn parse(value: &str) -> Self {
        match value {
            "auto" => Self::Auto,
            "backwards" => Self::Backwards,
            "forwards" => Self::Forwards,
            "both" => Self::Both,
            _ => Self::None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Backwards => "backwards",
            Self::Forwards => "forwards",
            Self::Both => "both",
        }
    }

    pub fn resolved(self) -> Self {
        match self {
            Self::Auto => Self::None,
            fill => fill,
        }
    }
}

pub fn active_duration(duration: Duration, iterations: f64) -> Option<Duration> {
    if duration.is_zero() || iterations == 0.0 {
        return Some(Duration::ZERO);
    }
    if !iterations.is_finite() {
        return None;
    }
    Duration::try_from_secs_f64(duration.as_secs_f64() * iterations.max(0.0)).ok()
}

pub fn duration(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX)
}

/// Delay and deadline arithmetic retain the sign and saturate only when
/// converting to a platform Duration or Instant.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct CssTime(i128);
impl CssTime {
    pub fn from_seconds(seconds: f64) -> Option<Self> {
        if seconds.is_nan() {
            return None;
        }
        let magnitude = duration(seconds.abs()).as_nanos() as i128;
        Some(Self(if seconds.is_sign_negative() {
            -magnitude
        } else {
            magnitude
        }))
    }
    pub fn seconds(self) -> f64 {
        self.0 as f64 / 1e9
    }
    pub fn is_positive(self) -> bool {
        self.0 > 0
    }
    pub fn add_duration(self, value: Duration) -> Self {
        Self(self.0 + value.as_nanos() as i128)
    }
    #[cfg(test)]
    fn remaining_since(self, local: Duration) -> Option<Duration> {
        Self::to_duration((self.0 - local.as_nanos() as i128).max(0))
    }
    pub fn elapsed_at(self, local: Duration) -> Duration {
        Self::to_duration((local.as_nanos() as i128 - self.0).max(0)).unwrap_or(Duration::MAX)
    }
    fn to_duration(nanos: i128) -> Option<Duration> {
        Some(Duration::new(
            u64::try_from(nanos / 1_000_000_000).ok()?,
            (nanos % 1_000_000_000) as u32,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_duration_has_no_finite_end_for_infinite_or_overflowing_iterations() {
        assert_eq!(active_duration(Duration::from_secs(1), f64::INFINITY), None);
        assert_eq!(active_duration(Duration::MAX, 2.0), None);
        assert_eq!(
            active_duration(Duration::from_secs(2), 1.5),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            active_duration(Duration::ZERO, f64::INFINITY),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn signed_time_keeps_negative_delay_and_checked_overflow() {
        let delay = CssTime::from_seconds(-0.1).unwrap();
        assert!(
            delay
                .elapsed_at(Duration::ZERO)
                .abs_diff(Duration::from_millis(100))
                < Duration::from_nanos(2)
        );
        assert!(
            delay
                .add_duration(Duration::from_millis(200))
                .remaining_since(Duration::ZERO)
                .unwrap()
                .abs_diff(Duration::from_millis(100))
                < Duration::from_nanos(2)
        );
        assert!(
            !CssTime::from_seconds(-0.4)
                .unwrap()
                .add_duration(Duration::from_millis(200))
                .is_positive()
        );
        let huge = CssTime::from_seconds(1e30).unwrap();
        assert_eq!(
            huge.add_duration(Duration::MAX)
                .remaining_since(Duration::ZERO),
            None
        );
        assert!(
            !CssTime::from_seconds(-1e30)
                .unwrap()
                .add_duration(Duration::MAX)
                .is_positive()
        );
    }
}
