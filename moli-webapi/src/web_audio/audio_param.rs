use super::*;
use crate::interfaces as web_api_interfaces;
use dsp::{AutomationEvent, AutomationKind};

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
    #[webapi(method, length = 2, callback = linear_ramp_to_value_at_time)]
    linear_ramp_to_value_at_time: (),
    #[webapi(method, length = 2, callback = exponential_ramp_to_value_at_time)]
    exponential_ramp_to_value_at_time: (),
    #[webapi(method, length = 3, callback = set_target_at_time)]
    set_target_at_time: (),
    #[webapi(method, length = 1, callback = cancel_scheduled_values)]
    cancel_scheduled_values: (),
    #[webapi(method, length = 1, callback = cancel_and_hold_at_time)]
    cancel_and_hold_at_time: (),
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
        schedule_value(scope, args.this(), parsed.value, 0.0);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.setValueAtTime")]
struct SetValueAtTimeArgs {
    #[webidl(required)]
    value: f32,
    #[webidl(required, converter = "double")]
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
    schedule_value(scope, param, parsed.value, parsed.start_time);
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
    let events = read_events(scope, param);
    dsp::Param::with_automation(value, events, rate, min..=max, k_rate)
}

fn read_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
) -> Vec<AutomationEvent> {
    let mut events = Vec::new();
    if let Some(schedule) = web_audio_array_slot(scope, param, SCHEDULE) {
        for index in 0..schedule.length() {
            let Some(event) = schedule
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
            else {
                continue;
            };
            let kind = match read_event_number(scope, event, 2) as i32 {
                0 => AutomationKind::SetValue,
                1 => AutomationKind::LinearRamp {
                    initial_value: read_event_number(scope, event, 3),
                },
                2 => AutomationKind::ExponentialRamp {
                    initial_value: read_event_number(scope, event, 3),
                },
                3 => AutomationKind::SetTarget {
                    time_constant: read_event_number(scope, event, 3) as f32,
                },
                _ => unreachable!("AudioParam automation event kind"),
            };
            events.push(AutomationEvent {
                time: read_event_number(scope, event, 0),
                value: read_event_number(scope, event, 1) as f32,
                kind,
            });
        }
    }
    events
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

fn schedule_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
    time: f64,
) {
    if time == 0.0 {
        set_value(scope, param, value);
    }
    schedule_event(
        scope,
        param,
        AutomationEvent {
            time,
            value,
            kind: AutomationKind::SetValue,
        },
    );
}

pub(super) fn set_spatial_values<'s, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    parameters: [v8::Local<'s, v8::Object>; N],
    values: [f32; N],
) {
    for (param, value) in parameters.into_iter().zip(values) {
        schedule_value(scope, param, value, 0.0);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.linearRampToValueAtTime")]
struct LinearRampArgs {
    #[webidl(required)]
    value: f32,
    #[webidl(required, converter = "double")]
    end_time: f64,
}

fn linear_ramp_to_value_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<LinearRampArgs>(scope, &args) else {
        return;
    };
    if parsed.end_time < 0.0 {
        throw_range_error(scope, "AudioParam end time must not be negative.");
        return;
    }
    let param = args.this();
    let initial_value = web_audio_number_slot(scope, param, VALUE).expect("AudioParam value");
    schedule_event(
        scope,
        param,
        AutomationEvent {
            time: parsed.end_time,
            value: parsed.value,
            kind: AutomationKind::LinearRamp { initial_value },
        },
    );
    rv.set(param.into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.exponentialRampToValueAtTime")]
struct ExponentialRampArgs {
    #[webidl(required, converter = "float")]
    value: f32,
    #[webidl(required, converter = "double")]
    end_time: f64,
}

fn exponential_ramp_to_value_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<ExponentialRampArgs>(scope, &args) else {
        return;
    };
    if parsed.end_time < 0.0 {
        throw_range_error(scope, "AudioParam end time must not be negative.");
        return;
    }
    if parsed.value == 0.0 {
        throw_range_error(scope, "An exponential ramp must end at a nonzero value.");
        return;
    }
    let param = args.this();
    let initial_value = web_audio_number_slot(scope, param, VALUE).expect("AudioParam value");
    schedule_event(
        scope,
        param,
        AutomationEvent {
            time: parsed.end_time,
            value: parsed.value,
            kind: AutomationKind::ExponentialRamp { initial_value },
        },
    );
    rv.set(param.into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.setTargetAtTime")]
struct SetTargetArgs {
    #[webidl(required)]
    target: f32,
    #[webidl(required, converter = "double")]
    start_time: f64,
    #[webidl(required)]
    time_constant: f32,
}

fn set_target_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<SetTargetArgs>(scope, &args) else {
        return;
    };
    if parsed.start_time < 0.0 || parsed.time_constant < 0.0 {
        throw_range_error(
            scope,
            "AudioParam start time and time constant must not be negative.",
        );
        return;
    }
    let param = args.this();
    schedule_event(
        scope,
        param,
        AutomationEvent {
            time: parsed.start_time,
            value: parsed.target,
            kind: AutomationKind::SetTarget {
                time_constant: parsed.time_constant,
            },
        },
    );
    rv.set(param.into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam")]
struct CancelTimeArgs {
    #[webidl(required, converter = "double")]
    cancel_time: f64,
}

fn cancel_scheduled_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(param) = cancel_events(scope, &args, false) {
        rv.set(param.into());
    }
}

fn cancel_and_hold_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(param) = cancel_events(scope, &args, true) {
        rv.set(param.into());
    }
}

fn cancel_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    hold: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let parsed = webidl::parse_args::<CancelTimeArgs>(scope, args)?;
    if parsed.cancel_time < 0.0 {
        throw_range_error(scope, "AudioParam cancellation time must not be negative.");
        return None;
    }
    let param = args.this();
    let mut events = read_events(scope, param);
    if hold {
        dsp::cancel_and_hold(
            intrinsic_value(scope, param) as f32,
            &mut events,
            parsed.cancel_time,
        );
    } else {
        events.retain(|event| event.time < parsed.cancel_time);
    }
    let entries: Vec<_> = events
        .into_iter()
        .map(|event| store_event(scope, event).into())
        .collect();
    let schedule = v8::Array::new_with_elements(scope, &entries);
    set_private_value(scope, param, SCHEDULE, schedule.into());
    Some(param)
}

fn schedule_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    event: AutomationEvent,
) {
    let schedule = web_audio_array_slot(scope, param, SCHEDULE).unwrap_or_else(|| {
        let schedule = v8::Array::new(scope, 0);
        set_private_value(scope, param, SCHEDULE, schedule.into());
        schedule
    });
    let mut index = schedule.length();
    if matches!(event.kind, AutomationKind::SetValue)
        && let Some((last_index, last)) = index.checked_sub(1).and_then(|last_index| {
            schedule
                .get_index(scope, last_index)
                .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
                .map(|last| (last_index, last))
        })
        && read_event_number(scope, last, 0) == event.time
        && read_event_number(scope, last, 2) == 0.0
    {
        // Adjacent steps at the same time collapse to the most recent value.
        index = last_index;
    }
    let stored = store_event(scope, event);
    let index = v8::Integer::new_from_unsigned(scope, index)
        .to_string(scope)
        .expect("native array index should stringify");
    let _ = schedule.create_data_property(scope, index.into(), stored.into());
}

fn store_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: AutomationEvent,
) -> v8::Local<'s, v8::Array> {
    let (kind, detail) = match event.kind {
        AutomationKind::SetValue => (0, 0.0),
        AutomationKind::LinearRamp { initial_value } => (1, initial_value),
        AutomationKind::ExponentialRamp { initial_value } => (2, initial_value),
        AutomationKind::SetTarget { time_constant } => (3, f64::from(time_constant)),
    };
    v8::Array::new_with_elements(
        scope,
        &[
            v8::Number::new(scope, event.time).into(),
            v8::Number::new(scope, f64::from(event.value)).into(),
            v8::Integer::new(scope, kind).into(),
            v8::Number::new(scope, detail).into(),
        ],
    )
}

fn read_event_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Array>,
    index: u32,
) -> f64 {
    event
        .get_index(scope, index)
        .and_then(|value| value.number_value(scope))
        .expect("AudioParam automation event field")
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
