use super::throw_type_error;
use crate::{animation_model::Easing, webidl};
use moli_animation::{CssTime, EffectDuration, FillMode, PlaybackDirection};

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

pub(super) struct TimingPatch {
    pub(super) delay: Option<CssTime>,
    pub(super) direction: Option<PlaybackDirection>,
    pub(super) duration: Option<EffectDuration>,
    pub(super) easing: Option<Easing>,
    pub(super) end_delay: Option<CssTime>,
    pub(super) fill: Option<FillMode>,
    pub(super) iteration_start: Option<f64>,
    pub(super) iterations: Option<f64>,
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

pub(super) fn constructor_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<TimingPatch> {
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
    validate_options(scope, options)
}

pub(super) fn update_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<TimingPatch> {
    let options = webidl::convert::<webidl::Dictionary<TimingOptions>>(
        scope,
        value,
        webidl::Context::argument("updateTiming", 1),
    )
    .map(|dictionary| dictionary.0);
    validate_options(scope, options)
}

fn validate_options(
    scope: &mut v8::PinScope<'_, '_>,
    options: Result<TimingOptions, webidl::WebIdlError>,
) -> Option<TimingPatch> {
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
    let direction = match options.direction.as_deref() {
        None => None,
        Some("normal") => Some(PlaybackDirection::Normal),
        Some("reverse") => Some(PlaybackDirection::Reverse),
        Some("alternate") => Some(PlaybackDirection::Alternate),
        Some("alternate-reverse") => Some(PlaybackDirection::AlternateReverse),
        Some(_) => {
            throw_type_error(scope, "Invalid effect timing keyword");
            return None;
        }
    };
    if options.fill.as_ref().is_some_and(|v| {
        !matches!(
            v.as_str(),
            "none" | "auto" | "backwards" | "forwards" | "both"
        )
    }) {
        throw_type_error(scope, "Invalid effect timing keyword");
        return None;
    }
    let to_css_time =
        |milliseconds| CssTime::from_seconds(milliseconds / 1000.0).unwrap_or_default();
    Some(TimingPatch {
        delay: options.delay.map(to_css_time),
        direction,
        duration: options.duration.map(|duration| duration.0),
        easing,
        end_delay: options.end_delay.map(to_css_time),
        fill: options.fill.as_deref().map(FillMode::parse),
        iteration_start: options.iteration_start,
        iterations: options.iterations.map(|iterations| iterations.0),
    })
}
