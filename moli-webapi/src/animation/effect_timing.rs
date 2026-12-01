use cssparser::Parser;
use moli_v8_util::{get_private_value, set_private_value, v8_string, v8str};
use moli_webidl::{self as webidl, WebIdlEnum, WebIdlEnumSnapshot};
use style::{
    context::QuirksMode,
    parser::{Parse, ParserContext},
    stylesheets::{CssRuleType, Origin, UrlExtraData},
    values::{
        generics::easing::BeforeFlag,
        specified::{
            animation::{AnimationDirection, AnimationFillMode},
            easing::TimingFunction,
        },
    },
};
use style_traits::{ParsingMode, ToCss};

use super::KEYFRAME_EFFECT_END_TIME_SLOT;

const TIMING_SLOT: &str = "__moliKeyframeEffectTiming";
const CSS_OVERRIDES_SLOT: &str = "__moliKeyframeEffectCssOverrides";
const CSS_DELAY: u32 = 1 << 0;
const CSS_DIRECTION: u32 = 1 << 1;
const CSS_DURATION: u32 = 1 << 2;
const CSS_FILL: u32 = 1 << 3;
const CSS_ITERATIONS: u32 = 1 << 4;
const OTHER_TIMING_OVERRIDES: u32 = 1 << 5;
const MEMBERS: [&str; 8] = [
    "delay",
    "direction",
    "duration",
    "easing",
    "endDelay",
    "fill",
    "iterationStart",
    "iterations",
];

#[derive(Clone, Copy, Default, PartialEq, Eq, WebIdlEnum)]
#[webidl(rename_all = "kebab-case")]
enum FillMode {
    #[default]
    Auto,
    None,
    Forwards,
    Backwards,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EffectPhase {
    Before,
    Active,
    After,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, WebIdlEnum)]
#[webidl(rename_all = "kebab-case")]
enum PlaybackDirection {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl PlaybackDirection {
    fn is_backwards(self, iteration: f64) -> bool {
        match self {
            Self::Normal => false,
            Self::Reverse => true,
            Self::Alternate => iteration % 2.0 == 1.0,
            Self::AlternateReverse => iteration.is_finite() && iteration % 2.0 == 0.0,
        }
    }
}

enum DurationInput {
    Number(f64),
    Text(String),
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "EffectTiming")]
pub(super) struct TimingMembers {
    #[webidl(converter = "double")]
    delay: Option<f64>,
    #[webidl(converter = "enum")]
    direction: Option<PlaybackDirection>,
    #[webidl(with = duration_member)]
    duration: Option<DurationInput>,
    #[webidl(converter = "dom_string")]
    easing: Option<String>,
    #[webidl(name = "endDelay", converter = "double")]
    end_delay: Option<f64>,
    #[webidl(converter = "enum")]
    fill: Option<FillMode>,
    #[webidl(name = "iterationStart", converter = "double")]
    iteration_start: Option<f64>,
    #[webidl(converter = "unrestricted_double")]
    iterations: Option<f64>,
}

impl TimingMembers {
    pub(super) fn from_keyframe_options<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        options: v8::Local<'s, v8::Value>,
        context: webidl::Context,
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(options) {
            return webidl::parse_dictionary_object(scope, object);
        }
        if options.is_null_or_undefined() {
            return Ok(Self::default());
        }
        let number = webidl::convert::<webidl::UnrestrictedDouble>(scope, options, context)?;
        Ok(Self {
            duration: Some(DurationInput::Number(number.0)),
            ..Self::default()
        })
    }

    fn css_override_mask(&self) -> u32 {
        (u32::from(self.delay.is_some()) * CSS_DELAY)
            | (u32::from(self.direction.is_some()) * CSS_DIRECTION)
            | (u32::from(self.duration.is_some()) * CSS_DURATION)
            | (u32::from(self.fill.is_some()) * CSS_FILL)
            | (u32::from(self.iterations.is_some()) * CSS_ITERATIONS)
            | (u32::from(
                self.easing.is_some() || self.end_delay.is_some() || self.iteration_start.is_some(),
            ) * OTHER_TIMING_OVERRIDES)
    }
}

fn duration_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Result<Option<DurationInput>, webidl::WebIdlError> {
    let context = webidl::Context::member("EffectTiming", name);
    let Some(value) = webidl::property_result(scope, object, name, context)?
        .filter(|value| !value.is_undefined())
    else {
        return Ok(None);
    };
    let duration = if let Ok(number) = v8::Local::<v8::Number>::try_from(value) {
        DurationInput::Number(number.value())
    } else {
        DurationInput::Text(webidl::convert::<webidl::DomString>(scope, value, context)?.0)
    };
    Ok(Some(duration))
}

#[derive(PartialEq)]
pub struct EffectTiming {
    delay: f64,
    direction: PlaybackDirection,
    duration: Option<f64>,
    easing: String,
    end_delay: f64,
    fill: FillMode,
    iteration_start: f64,
    iterations: f64,
}

impl Default for EffectTiming {
    fn default() -> Self {
        Self {
            delay: 0.0,
            direction: PlaybackDirection::Normal,
            duration: None,
            easing: "linear".to_owned(),
            end_delay: 0.0,
            fill: FillMode::Auto,
            iteration_start: 0.0,
            iterations: 1.0,
        }
    }
}

impl EffectTiming {
    pub(super) fn from_members(input: TimingMembers) -> Result<Self, webidl::WebIdlError> {
        let mut timing = Self::default();
        timing.apply(input)?;
        Ok(timing)
    }

    pub fn for_css(
        delay: f64,
        duration: f64,
        iterations: f64,
        fill: AnimationFillMode,
        direction: AnimationDirection,
    ) -> Self {
        Self {
            delay,
            duration: Some(duration),
            iterations,
            fill: match fill {
                AnimationFillMode::None => FillMode::None,
                AnimationFillMode::Forwards => FillMode::Forwards,
                AnimationFillMode::Backwards => FillMode::Backwards,
                AnimationFillMode::Both => FillMode::Both,
            },
            direction: match direction {
                AnimationDirection::Normal => PlaybackDirection::Normal,
                AnimationDirection::Reverse => PlaybackDirection::Reverse,
                AnimationDirection::Alternate => PlaybackDirection::Alternate,
                AnimationDirection::AlternateReverse => PlaybackDirection::AlternateReverse,
            },
            ..Self::default()
        }
    }

    pub fn for_css_transition(delay: f64, duration: f64, easing: String) -> Self {
        Self {
            easing,
            ..Self::for_css(
                delay,
                duration,
                1.0,
                AnimationFillMode::Backwards,
                AnimationDirection::Normal,
            )
        }
    }

    pub fn update<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        effect: v8::Local<'s, v8::Object>,
        value: v8::Local<'s, v8::Value>,
    ) -> Result<(), webidl::WebIdlError> {
        let input = webidl::parse_dictionary(
            scope,
            value,
            webidl::Context::argument("AnimationEffect.updateTiming", 1),
        )?
        .unwrap_or_default();
        // Accessors on the input dictionary may have changed the effect.
        let mut timing = Self::read(scope, effect);
        let overrides = read_css_overrides(scope, effect)
            .map(|overrides| overrides | TimingMembers::css_override_mask(&input));
        timing.apply(input)?;
        timing.store(scope, effect);
        if let Some(overrides) = overrides {
            let value = v8::Integer::new_from_unsigned(scope, overrides);
            set_private_value(scope, effect, CSS_OVERRIDES_SLOT, value.into());
        }
        Ok(())
    }

    pub fn initialize_css<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        effect: v8::Local<'s, v8::Object>,
    ) {
        let overrides = v8::Integer::new(scope, 0);
        set_private_value(scope, effect, CSS_OVERRIDES_SLOT, overrides.into());
        self.store(scope, effect);
    }

    pub fn synchronize_css<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        effect: v8::Local<'s, v8::Object>,
    ) {
        let Some(overrides) = read_css_overrides(scope, effect) else {
            return;
        };
        let old = Self::read(scope, effect);
        let timing = Self {
            delay: if overrides & CSS_DELAY == 0 {
                self.delay
            } else {
                old.delay
            },
            direction: if overrides & CSS_DIRECTION == 0 {
                self.direction
            } else {
                old.direction
            },
            duration: if overrides & CSS_DURATION == 0 {
                self.duration
            } else {
                old.duration
            },
            fill: if overrides & CSS_FILL == 0 {
                self.fill
            } else {
                old.fill
            },
            iterations: if overrides & CSS_ITERATIONS == 0 {
                self.iterations
            } else {
                old.iterations
            },
            easing: old.easing.clone(),
            ..old
        };
        if timing != old {
            timing.store(scope, effect);
        }
    }

    pub fn uses_script_timing<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        effect: v8::Local<'s, v8::Object>,
    ) -> bool {
        read_css_overrides(scope, effect) != Some(0)
    }

    fn apply(&mut self, input: TimingMembers) -> Result<(), webidl::WebIdlError> {
        let invalid = |name, expected| {
            webidl::WebIdlError::cannot_convert(
                webidl::Context::member("EffectTiming", name),
                expected,
            )
        };
        let iteration_start = input.iteration_start.unwrap_or(self.iteration_start);
        if iteration_start < 0.0 {
            return Err(invalid("iterationStart", "a non-negative number"));
        }
        let iterations = input.iterations.unwrap_or(self.iterations);
        if iterations.is_nan() || iterations < 0.0 {
            return Err(invalid("iterations", "a non-negative number"));
        }
        let duration = match input.duration {
            None => self.duration,
            Some(DurationInput::Number(value)) if value >= 0.0 => Some(value),
            Some(DurationInput::Text(text)) if text == "auto" => None,
            _ => return Err(invalid("duration", "a non-negative number or 'auto'")),
        };
        let easing = input
            .easing
            .map(|text| {
                parse_easing(&text)
                    .map(|easing| easing.to_css_string())
                    .ok_or_else(|| invalid("easing", "an easing function"))
            })
            .transpose()?;
        self.delay = input.delay.unwrap_or(self.delay);
        self.direction = input.direction.unwrap_or(self.direction);
        self.duration = duration;
        if let Some(easing) = easing {
            self.easing = easing;
        }
        self.end_delay = input.end_delay.unwrap_or(self.end_delay);
        self.fill = input.fill.unwrap_or(self.fill);
        self.iteration_start = iteration_start;
        self.iterations = iterations;
        Ok(())
    }

    pub fn read<'s>(scope: &mut v8::PinScope<'s, '_>, effect: v8::Local<'s, v8::Object>) -> Self {
        let Some(record) = get_private_value(scope, effect, TIMING_SLOT)
            .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        else {
            return Self::default();
        };
        let [
            delay,
            direction,
            duration,
            easing,
            end_delay,
            fill,
            iteration_start,
            iterations,
        ] = std::array::from_fn(|index| {
            record
                .get_index(scope, index as u32)
                .expect("effect timing record has all members")
        });
        Self {
            delay: delay.number_value(scope).expect("stored delay is a number"),
            direction: PlaybackDirection::parse_token(&direction.to_rust_string_lossy(scope))
                .expect("stored playback direction"),
            duration: v8::Local::<v8::Number>::try_from(duration)
                .ok()
                .map(|value| value.value()),
            easing: easing.to_rust_string_lossy(scope),
            end_delay: end_delay
                .number_value(scope)
                .expect("stored end delay is a number"),
            fill: FillMode::parse_token(&fill.to_rust_string_lossy(scope))
                .expect("stored fill mode"),
            iteration_start: iteration_start
                .number_value(scope)
                .expect("stored iteration start is a number"),
            iterations: iterations
                .number_value(scope)
                .expect("stored iteration count is a number"),
        }
    }

    pub fn store<'s>(&self, scope: &mut v8::PinScope<'s, '_>, effect: v8::Local<'s, v8::Object>) {
        let values = self.values(scope, false);
        let record = v8::Array::new_with_elements(scope, &values);
        set_private_value(scope, effect, TIMING_SLOT, record.into());
        let end = v8::Number::new(scope, self.end_time());
        set_private_value(scope, effect, KEYFRAME_EFFECT_END_TIME_SLOT, end.into());
    }

    fn values<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        computed: bool,
    ) -> [v8::Local<'s, v8::Value>; MEMBERS.len()] {
        let duration = match self.duration {
            Some(value) => v8::Number::new(scope, value).into(),
            None if computed => v8::Number::new(scope, 0.0).into(),
            None => v8str(scope, "auto").into(),
        };
        let fill = if computed && self.fill == FillMode::Auto {
            FillMode::None
        } else {
            self.fill
        };
        [
            v8::Number::new(scope, self.delay).into(),
            v8str(scope, self.direction.snapshot_token()).into(),
            duration,
            v8_string(scope, &self.easing)
                .expect("validated easing string")
                .into(),
            v8::Number::new(scope, self.end_delay).into(),
            v8str(scope, fill.snapshot_token()).into(),
            v8::Number::new(scope, self.iteration_start).into(),
            v8::Number::new(scope, self.iterations).into(),
        ]
    }

    fn snapshot<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        computed: bool,
    ) -> v8::Local<'s, v8::Object> {
        let values = self.values(scope, computed);
        let snapshot = v8::Object::new(scope);
        for (name, value) in MEMBERS.into_iter().zip(values) {
            let _ = snapshot.create_data_property(scope, v8str(scope, name).into(), value);
        }
        snapshot
    }

    pub fn specified_snapshot<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Object> {
        self.snapshot(scope, false)
    }

    pub fn computed_snapshot<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        local_time: Option<f64>,
        backwards: bool,
    ) -> v8::Local<'s, v8::Object> {
        let snapshot = self.snapshot(scope, true);
        let sample = local_time.and_then(|time| self.sample(time, backwards));
        for (name, value) in [
            ("activeDuration", Some(self.active_duration())),
            ("currentIteration", sample.map(|(iteration, _)| iteration)),
            ("endTime", Some(self.end_time())),
            ("localTime", local_time),
            ("progress", sample.map(|(_, progress)| progress)),
        ] {
            let value = match value {
                Some(number) => v8::Number::new(scope, number).into(),
                None => v8::null(scope).into(),
            };
            let _ = snapshot.create_data_property(scope, v8str(scope, name).into(), value);
        }
        snapshot
    }

    pub fn duration(&self) -> f64 {
        self.duration.unwrap_or(0.0)
    }

    pub fn delay(&self) -> f64 {
        self.delay
    }

    pub fn end_delay(&self) -> f64 {
        self.end_delay
    }

    pub fn active_duration(&self) -> f64 {
        let duration = self.duration();
        if duration == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            duration * self.iterations
        }
    }

    pub fn end_time(&self) -> f64 {
        (self.delay + self.active_duration() + self.end_delay).max(0.0)
    }

    pub fn phase(&self, local_time: f64, backwards: bool, include_endpoints: bool) -> EffectPhase {
        let end_time = self.end_time();
        let start = self.delay.clamp(0.0, end_time);
        let end = (self.delay + self.active_duration()).clamp(0.0, end_time);
        if local_time < start || (!include_endpoints && backwards && local_time == start) {
            EffectPhase::Before
        } else if local_time > end || (!include_endpoints && !backwards && local_time == end) {
            EffectPhase::After
        } else {
            EffectPhase::Active
        }
    }

    fn applies_in_phase(&self, phase: EffectPhase) -> bool {
        match phase {
            EffectPhase::Before => matches!(self.fill, FillMode::Backwards | FillMode::Both),
            EffectPhase::Active => true,
            EffectPhase::After => matches!(self.fill, FillMode::Forwards | FillMode::Both),
        }
    }

    pub fn is_current_or_in_effect(&self, local_time: f64, playback_rate: f64) -> bool {
        let phase = self.phase(local_time, playback_rate < 0.0, false);
        self.applies_in_phase(phase)
            || (phase == EffectPhase::Before && playback_rate > 0.0)
            || (phase == EffectPhase::After && playback_rate < 0.0)
    }

    pub fn progress(&self, local_time: f64, backwards: bool) -> Option<f64> {
        self.sample(local_time, backwards)
            .map(|(_, progress)| progress)
    }

    /// Returns the current iteration and transformed progress when the effect applies.
    pub fn sample(&self, local_time: f64, backwards: bool) -> Option<(f64, f64)> {
        self.sample_with_interval(local_time, backwards, false)
    }

    /// Committing styles can sample both endpoints without a fill mode.
    pub fn sample_including_endpoints(
        &self,
        local_time: f64,
        backwards: bool,
    ) -> Option<(f64, f64)> {
        self.sample_with_interval(local_time, backwards, true)
    }

    fn sample_with_interval(
        &self,
        local_time: f64,
        backwards: bool,
        include_endpoints: bool,
    ) -> Option<(f64, f64)> {
        let phase = self.phase(local_time, backwards, include_endpoints);
        if !self.applies_in_phase(phase) {
            return None;
        }
        let active_duration = self.active_duration();
        let before = phase == EffectPhase::Before;
        let after = phase == EffectPhase::After;
        let time = local_time - self.delay;
        let active_time = match phase {
            EffectPhase::Before => time.max(0.0),
            EffectPhase::Active => time,
            EffectPhase::After => time.clamp(0.0, active_duration),
        };
        let duration = self.duration();
        let overall = if duration == 0.0 {
            if before { 0.0 } else { self.iterations }
        } else {
            active_time / duration
        } + self.iteration_start;
        let mut progress = if overall.is_infinite() {
            self.iteration_start
        } else {
            overall
        } % 1.0;
        if progress == 0.0 && !before && active_time == active_duration && self.iterations != 0.0 {
            progress = 1.0;
        }
        let iteration = if after && self.iterations.is_infinite() {
            f64::INFINITY
        } else if progress == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        let reverse = self.direction.is_backwards(iteration);
        if reverse {
            progress = 1.0 - progress;
        }
        if self.easing != "linear" {
            let flag = if (before && !reverse) || (after && reverse) {
                BeforeFlag::Set
            } else {
                BeforeFlag::Unset
            };
            let easing = parse_easing(&self.easing)
                .and_then(|value| value.to_computed_value_without_context());
            if let Some(easing) = easing {
                progress = easing.calculate_output(progress, flag, 1e-7);
            }
        }
        Some((iteration, progress))
    }
}

fn read_css_overrides<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    effect: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    get_private_value(scope, effect, CSS_OVERRIDES_SLOT)?.uint32_value(scope)
}

pub(super) fn parse_easing(text: &str) -> Option<TimingFunction> {
    let url = UrlExtraData::from(url::Url::parse("about:blank").expect("static URL"));
    let context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    Parser::new(text)
        .parse_entirely(|parser| TimingFunction::parse(&context, parser))
        .ok()
        .filter(|value| value.to_computed_value_without_context().is_some())
}
