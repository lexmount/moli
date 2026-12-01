use super::*;
use crate::{
    animation_model::{Easing, Effect},
    webidl,
};
use moli_animation::{CssTime, EffectDuration, FillMode};

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "OptionalEffectTiming")]
struct TimingOptions {
    #[webidl(converter = "double")]
    delay: Option<f64>,
    direction: Option<String>,
    #[webidl(converter = "raw")]
    duration: Option<TimingDuration>,
    easing: Option<String>,
    #[webidl(converter = "double")]
    end_delay: Option<f64>,
    fill: Option<String>,
    #[webidl(converter = "double")]
    iteration_start: Option<f64>,
    #[webidl(converter = "raw")]
    iterations: Option<webidl::UnrestrictedDouble>,
}

struct TimingDuration(EffectDuration);

impl TimingDuration {
    fn from_milliseconds(value: f64) -> Result<Self, webidl::WebIdlError> {
        if value.is_nan() || value < 0.0 {
            return Err(webidl::WebIdlError::custom_message(
                "duration must be non-negative",
            ));
        }
        Ok(Self(EffectDuration::from_seconds(value / 1000.0)))
    }
}

impl<'s> webidl::WebIdlConverter<'s> for TimingDuration {
    type Options = ();
    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _options: &Self::Options,
    ) -> Result<Self, webidl::WebIdlError> {
        if value.is_string() {
            let text = webidl::convert::<webidl::DomString>(scope, value, context)?.0;
            if text == "auto" {
                return Ok(Self(EffectDuration::Auto));
            }
            return Err(webidl::WebIdlError::custom_message(
                "duration must be a non-negative number or 'auto'",
            ));
        }
        let value = webidl::convert::<webidl::UnrestrictedDouble>(scope, value, context)?.0;
        Self::from_milliseconds(value)
    }
}

pub(super) fn initialize_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    effect: &Effect,
) -> Option<()> {
    let context = webidl::Context::argument("KeyframeEffect", 3);
    let options = if value.is_object() || value.is_null_or_undefined() {
        webidl::convert::<webidl::Dictionary<TimingOptions>>(scope, value, context)
            .map(|dictionary| dictionary.0)
    } else {
        webidl::convert::<webidl::UnrestrictedDouble>(scope, value, context)
            .and_then(|number| TimingDuration::from_milliseconds(number.0))
            .map(|duration| TimingOptions {
                duration: Some(duration),
                ..Default::default()
            })
    };
    apply_timing(scope, effect, options)
}

pub(super) fn update_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    effect: &Effect,
) -> Option<()> {
    let options = webidl::convert::<webidl::Dictionary<TimingOptions>>(
        scope,
        value,
        webidl::Context::argument("updateTiming", 1),
    )
    .map(|dictionary| dictionary.0);
    apply_timing(scope, effect, options)
}

fn apply_timing(
    scope: &mut v8::PinScope<'_, '_>,
    effect: &Effect,
    options: Result<TimingOptions, webidl::WebIdlError>,
) -> Option<()> {
    let options = match options {
        Ok(options) => options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return None;
        }
    };
    let easing = if let Some(value) = options.easing {
        match Easing::parse(&value) {
            Some(easing) => Some(easing),
            None => {
                throw_type_error(scope, "Invalid easing function");
                return None;
            }
        }
    } else {
        None
    };
    if options
        .iterations
        .as_ref()
        .is_some_and(|v| v.0.is_nan() || v.0 < 0.0)
        || options.iteration_start.is_some_and(|v| v < 0.0)
    {
        throw_type_error(scope, "Iteration values must be non-negative");
        return None;
    }
    if options.direction.as_ref().is_some_and(|v| {
        !matches!(
            v.as_str(),
            "normal" | "reverse" | "alternate" | "alternate-reverse"
        )
    }) || options.fill.as_ref().is_some_and(|v| {
        !matches!(
            v.as_str(),
            "none" | "auto" | "backwards" | "forwards" | "both"
        )
    }) {
        throw_type_error(scope, "Invalid effect timing keyword");
        return None;
    }
    // Timing dictionary getters can move the effect. Read its owner after
    // conversions and validation, before modifying the effect's timing.
    let animation = effect.borrow().animation();
    if let Some(animation) = animation {
        animation
            .borrow_mut()
            .playback
            .preserve_current_time_on_timing_change(super::operations::animation_time(scope));
    }
    let mut effect = effect.borrow_mut();
    if let Some(v) = options.delay {
        effect.timing_overrides.delay = true;
        effect.timing.delay = CssTime::from_seconds(v / 1000.0).unwrap_or_default();
    }
    if let Some(v) = options.duration {
        effect.timing_overrides.duration = true;
        effect.timing.duration = v.0;
    }
    if let Some(v) = options.iterations {
        effect.timing_overrides.iterations = true;
        effect.timing.iterations = v.0;
    }
    if let Some(v) = options.end_delay {
        effect.timing.end_delay = CssTime::from_seconds(v / 1000.0).unwrap_or_default();
    }
    if let Some(v) = options.iteration_start {
        effect.timing.iteration_start = v;
    }
    if let Some(v) = options.direction {
        effect.timing_overrides.direction = true;
        effect.timing.direction = v;
    }
    if let Some(v) = options.fill {
        effect.timing_overrides.fill = true;
        effect.timing.fill = FillMode::parse(&v);
    }
    if let Some(v) = easing {
        effect.easing = v;
    }
    Some(())
}
