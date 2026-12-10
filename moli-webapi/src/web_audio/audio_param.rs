use super::*;
use crate::interfaces as web_api_interfaces;

const DEFAULT_VALUE: &str = "__moliAudioParamDefaultValue";
const VALUE: &str = "__moliAudioParamValue";
const PENDING_RENDER_VALUE: &str = "__moliAudioParamPendingRenderValue";
const MIN_VALUE: &str = "__moliAudioParamMinValue";
const MAX_VALUE: &str = "__moliAudioParamMaxValue";
const SCHEDULE: &str = "__moliAudioParamSchedule";
const AUTOMATION_RATE: &str = "__moliAudioParamAutomationRate";
const FIXED_AUTOMATION_RATE: &str = "__moliAudioParamFixedAutomationRate";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioParam)]
struct AudioParamObjectDeclaration {
    #[webapi(slot = VALUE)]
    value: f64,
    #[webapi(slot = DEFAULT_VALUE)]
    default_value: f64,
    #[webapi(slot = MIN_VALUE)]
    min_value: f64,
    #[webapi(slot = MAX_VALUE)]
    max_value: f64,
    #[webapi(method, length = 2, callback = audio_param_set_value_at_time_callback)]
    set_value_at_time: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioParam, enumerable)]
struct AudioParamPrototypeDeclaration {
    #[webapi(accessor_property, getter = value_getter, setter = value_setter)]
    value: (),
    #[webapi(accessor_property, getter = default_value)]
    default_value: (),
    #[webapi(accessor_property, getter = min_value)]
    min_value: (),
    #[webapi(accessor_property, getter = max_value)]
    max_value: (),
    #[webapi(accessor_property, getter = automation_rate_getter, setter = automation_rate_setter)]
    automation_rate: (),
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    AudioParamPrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

pub fn audio_param<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: f64,
    min: f64,
    max: f64,
) -> v8::Local<'s, v8::Object> {
    let value = value as f32 as f64;
    let param =
        AudioParamObjectDeclaration::new(value, value, min as f32 as f64, max as f32 as f64)
            .bind(scope)
            .expect("AudioParam declaration should bind");
    initialize_rate(scope, param, "a-rate", false);
    param
}

pub fn initialize_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    rate: &'static str,
    fixed: bool,
) {
    let rate = v8str(scope, rate);
    let fixed = v8::Boolean::new(scope, fixed);
    set_private_value(scope, param, AUTOMATION_RATE, rate.into());
    set_private_value(scope, param, FIXED_AUTOMATION_RATE, fixed.into());
}

pub(super) fn set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
) {
    let min = web_audio_number_slot(scope, param, MIN_VALUE).expect("AudioParam minimum");
    let max = web_audio_number_slot(scope, param, MAX_VALUE).expect("AudioParam maximum");
    set_web_audio_number_slot(scope, param, VALUE, f64::from(value).clamp(min, max));
    // A write between startRendering() and completion wins over the snapshot.
    if get_private_value(scope, param, PENDING_RENDER_VALUE).is_some() {
        set_private_value(
            scope,
            param,
            PENDING_RENDER_VALUE,
            v8::undefined(scope).into(),
        );
    }
}

pub(super) fn stage_render_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
) -> bool {
    let value = f64::from(value);
    if web_audio_number_slot(scope, param, VALUE).map(f64::to_bits) == Some(value.to_bits()) {
        return false;
    }
    set_web_audio_number_slot(scope, param, PENDING_RENDER_VALUE, value);
    true
}

pub(super) fn publish_render_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
) {
    if let Some(value) = web_audio_number_slot(scope, param, PENDING_RENDER_VALUE) {
        set_value(scope, param, value as f32);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.value")]
struct ValueArgs {
    #[webidl(required)]
    value: f32,
}

fn value_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    read_metadata(scope, args, rv, VALUE);
}

fn value_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    if let Some(parsed) = webidl::parse_args::<ValueArgs>(scope, &args) {
        set_value(scope, args.this(), parsed.value);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.setValueAtTime")]
struct SetValueAtTimeArgs {
    #[webidl(required)]
    value: f32,
    #[webidl(required)]
    start_time: f64,
}

fn audio_param_set_value_at_time_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<SetValueAtTimeArgs>(scope, &args) else {
        return;
    };
    let param = args.this();
    if web_audio_number_slot(scope, param, VALUE).is_none() {
        throw_type_error(scope, "Illegal invocation: expected an AudioParam.");
        return;
    }
    if parsed.start_time < 0.0 {
        throw_range_error(scope, "AudioParam start time must not be negative.");
        return;
    }
    if parsed.start_time == 0.0 {
        set_value(scope, param, parsed.value);
    } else {
        let schedule = web_audio_array_slot(scope, param, SCHEDULE).unwrap_or_else(|| {
            let schedule = v8::Array::new(scope, 0);
            set_private_value(scope, param, SCHEDULE, schedule.into());
            schedule
        });
        let event = v8::Array::new_with_elements(
            scope,
            &[
                v8::Number::new(scope, parsed.start_time).into(),
                v8::Number::new(scope, f64::from(parsed.value)).into(),
            ],
        );
        let index = v8::Integer::new_from_unsigned(scope, schedule.length())
            .to_string(scope)
            .expect("native array index should stringify");
        let _ = schedule.create_data_property(scope, index.into(), event.into());
    }
    rv.set(param.into());
}

pub(super) fn intrinsic_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
) -> f64 {
    web_audio_number_slot(scope, param, VALUE).expect("AudioParam value")
}

pub(super) fn render_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    rate: f64,
) -> dsp::Param {
    let value = intrinsic_value(scope, param) as f32;
    let min = web_audio_number_slot(scope, param, MIN_VALUE).expect("AudioParam minimum");
    let max = web_audio_number_slot(scope, param, MAX_VALUE).expect("AudioParam maximum");
    let k_rate = get_private_value(scope, param, AUTOMATION_RATE)
        .is_some_and(|value| value.strict_equals(v8str(scope, "k-rate").into()));
    let mut events = Vec::new();
    if let Some(schedule) = web_audio_array_slot(scope, param, SCHEDULE) {
        for index in 0..schedule.length() {
            let Some(event) = schedule
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
            else {
                continue;
            };
            let time = event
                .get_index(scope, 0)
                .and_then(|value| value.number_value(scope))
                .expect("AudioParam event time");
            let value = event
                .get_index(scope, 1)
                .and_then(|value| value.number_value(scope))
                .expect("AudioParam event value");
            events.push((time, value.clamp(min, max) as f32));
        }
        // Stable ordering makes the last event win at each timestamp.
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    let events = events
        .into_iter()
        .map(|(time, value)| (dsp::first_frame(time, rate), value))
        .collect();
    dsp::Param::new(value, events, k_rate)
}

fn automation_rate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = get_private_value(scope, args.this(), AUTOMATION_RATE) {
        rv.set(value);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.automationRate")]
struct AutomationRateArgs {
    #[webidl(required)]
    value: String,
}

fn automation_rate_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<AutomationRateArgs>(scope, &args) else {
        return;
    };
    let rate = match parsed.value.as_str() {
        "a-rate" => "a-rate",
        "k-rate" => "k-rate",
        _ => return,
    };
    let param = args.this();
    let fixed = get_private_value(scope, param, FIXED_AUTOMATION_RATE)
        .is_some_and(|value| value.boolean_value(scope));
    let current = get_private_value(scope, param, AUTOMATION_RATE)
        .map(|value| value.to_rust_string_lossy(scope));
    if fixed && current.as_deref() != Some(parsed.value.as_str()) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The AudioParam automation rate cannot be changed.",
        );
        return;
    }
    let value = v8str(scope, rate);
    set_private_value(scope, param, AUTOMATION_RATE, value.into());
}

pub fn detune_param<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let limit = (1200.0_f32 * f32::MAX.log2()) as f64;
    audio_param(scope, 0.0, -limit, limit)
}

fn read_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    slot: &'static str,
) {
    let Some(value) = web_audio_number_slot(scope, args.this(), slot) else {
        throw_type_error(scope, "Illegal invocation: expected an AudioParam.");
        return;
    };
    rv.set(v8::Number::new(scope, value).into());
}

fn default_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    read_metadata(scope, args, rv, DEFAULT_VALUE);
}

fn min_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    read_metadata(scope, args, rv, MIN_VALUE);
}

fn max_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    read_metadata(scope, args, rv, MAX_VALUE);
}
