use super::*;
use crate::{
    animation_model::{Easing, Effect, KeyframeDeclarations, KeyframeTrackBuilder},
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
            .preserve_current_time_on_timing_change(super::native::animation_time(scope));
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

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "BaseKeyframe")]
struct KeyframeMetadata {
    composite: Option<String>,
    easing: Option<String>,
    #[webidl(nullable, converter = "double")]
    offset: Option<f64>,
}

pub(super) fn keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    target: Option<v8::Local<'s, v8::Object>>,
) -> Option<Vec<crate::animation_model::SpecifiedKeyframes>> {
    if value.is_null_or_undefined() {
        return Some(Vec::new());
    }
    let object = match v8::Local::<v8::Object>::try_from(value) {
        Ok(object) => object,
        Err(_) => {
            throw_type_error(scope, "Keyframes must be an object");
            return None;
        }
    };
    let base_url = target
        .or_else(|| native::current_document(scope))
        .and_then(|target| {
            let (runtime, node) = node_runtime_and_handle_from_object(scope, target).ok()?;
            let runtime = unsafe { &*runtime };
            let document = runtime.dom_host().owner_document_handle(node)?;
            Some(runtime.document_base_url_for_handle(document))
        });
    let mut result = KeyframeTrackBuilder::default();
    if let Ok(array) = v8::Local::<v8::Array>::try_from(object) {
        let count = array.length();
        let mut inputs = Vec::with_capacity(count as usize);
        for index in 0..count {
            let frame = match v8::Local::<v8::Object>::try_from(array.get_index(scope, index)?) {
                Ok(frame) => frame,
                Err(_) => {
                    throw_type_error(scope, "Keyframes must be objects");
                    return None;
                }
            };
            let metadata = match webidl::convert::<webidl::Dictionary<KeyframeMetadata>>(
                scope,
                frame.into(),
                webidl::Context::argument("KeyframeEffect", 2),
            ) {
                Ok(value) => value.0,
                Err(error) => {
                    webidl::throw_error(scope, &error);
                    return None;
                }
            };
            if metadata
                .composite
                .as_deref()
                .is_some_and(|v| !matches!(v, "auto" | "replace" | "add" | "accumulate"))
            {
                throw_type_error(scope, "Invalid keyframe composite operation");
                return None;
            }
            let easing = match metadata.easing.as_deref() {
                None | Some("linear") => None,
                Some(css) => {
                    let Some(easing) = Easing::parse(css) else {
                        throw_type_error(scope, "Invalid keyframe easing");
                        return None;
                    };
                    Some(std::rc::Rc::new(easing))
                }
            };
            let names = frame.get_own_property_names(scope, Default::default())?;
            let mut properties = Vec::new();
            for j in 0..names.length() {
                let key = names.get_index(scope, j)?;
                let property = key.to_string(scope)?.to_rust_string_lossy(scope);
                if matches!(property.as_str(), "offset" | "easing" | "composite") {
                    continue;
                }
                let property = moli_css_parse::canonical_style_property_identifier(&property);
                let text = frame
                    .get(scope, key)?
                    .to_string(scope)?
                    .to_rust_string_lossy(scope);
                properties.push((property, text));
            }
            inputs.push((metadata.offset, easing, properties));
        }
        let offsets = match moli_animation::resolve_keyframe_offsets(
            &inputs.iter().map(|i| i.0).collect::<Vec<_>>(),
        ) {
            Some(offsets) => offsets,
            None => {
                throw_type_error(
                    scope,
                    "Keyframe offsets must be ordered and lie between 0 and 1",
                );
                return None;
            }
        };
        for ((_, easing, properties), offset) in inputs.into_iter().zip(offsets) {
            result.push_frame(
                offset,
                easing,
                KeyframeDeclarations::from_script(properties, base_url.as_ref()),
            );
        }
    } else {
        fn list<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            value: v8::Local<'s, v8::Value>,
        ) -> Option<Vec<v8::Local<'s, v8::Value>>> {
            if value.is_undefined() {
                return Some(Vec::new());
            }
            if let Ok(array) = v8::Local::<v8::Array>::try_from(value) {
                (0..array.length())
                    .map(|i| array.get_index(scope, i))
                    .collect()
            } else {
                Some(vec![value])
            }
        }
        let raw_easing = object.get(scope, v8str(scope, "easing").into())?;
        let mut easings = Vec::new();
        for value in list(scope, raw_easing)? {
            let css = value.to_string(scope)?.to_rust_string_lossy(scope);
            let Some(easing) = Easing::parse(&css) else {
                throw_type_error(scope, "Invalid keyframe easing");
                return None;
            };
            easings.push((css != "linear").then(|| std::rc::Rc::new(easing)));
        }
        let raw_offsets = object.get(scope, v8str(scope, "offset").into())?;
        let mut offsets = Vec::new();
        for value in list(scope, raw_offsets)? {
            if value.is_null_or_undefined() {
                offsets.push(None);
            } else {
                let value = match webidl::convert::<webidl::Double>(
                    scope,
                    value,
                    webidl::Context::member("PropertyIndexedKeyframe", "offset"),
                ) {
                    Ok(value) => value.0,
                    Err(error) => {
                        webidl::throw_error(scope, &error);
                        return None;
                    }
                };
                offsets.push(Some(value));
            }
        }
        let mut raw_values = Vec::new();
        let names = object.get_own_property_names(scope, Default::default())?;
        for i in 0..names.length() {
            let key = names.get_index(scope, i)?;
            let property = key.to_string(scope)?.to_rust_string_lossy(scope);
            if matches!(property.as_str(), "offset" | "easing" | "composite") {
                continue;
            }
            let property = moli_css_parse::canonical_style_property_identifier(&property);
            let values = object.get(scope, key)?;
            if let Ok(values) = v8::Local::<v8::Array>::try_from(values) {
                let count = values.length();
                for j in 0..count {
                    let text = values
                        .get_index(scope, j)?
                        .to_string(scope)?
                        .to_rust_string_lossy(scope);
                    raw_values.push((
                        property.clone(),
                        if count <= 1 {
                            1.0
                        } else {
                            f64::from(j) / f64::from(count - 1)
                        },
                        text,
                    ));
                }
            } else {
                raw_values.push((
                    property,
                    1.0,
                    values.to_string(scope)?.to_rust_string_lossy(scope),
                ));
            }
        }
        let mut merged = raw_values
            .iter()
            .map(|(_, offset, _)| *offset)
            .collect::<Vec<_>>();
        merged.sort_by(f64::total_cmp);
        merged.dedup();
        let mut input_offsets = if offsets.is_empty() {
            merged.iter().copied().map(Some).collect::<Vec<_>>()
        } else {
            // Supplied metadata replaces the merged offsets. An omitted tail
            // remains unspecified and is distributed between its new bounds.
            vec![None; merged.len()]
        };
        for (target, value) in input_offsets.iter_mut().zip(offsets) {
            *target = value;
        }
        let Some(resolved) = moli_animation::resolve_keyframe_offsets(&input_offsets) else {
            throw_type_error(
                scope,
                "Keyframe offsets must be ordered and lie between 0 and 1",
            );
            return None;
        };
        let mut frames = vec![Vec::new(); merged.len()];
        for (property, offset, value) in raw_values {
            let index = merged.binary_search_by(|v| v.total_cmp(&offset)).ok()?;
            frames[index].push((property, value));
        }
        for (index, (properties, offset)) in frames.into_iter().zip(resolved).enumerate() {
            let easing = (!easings.is_empty())
                .then(|| easings[index % easings.len()].clone())
                .flatten();
            result.push_frame(
                offset,
                easing,
                KeyframeDeclarations::from_script(properties, base_url.as_ref()),
            );
        }
    }
    Some(result.finish())
}
