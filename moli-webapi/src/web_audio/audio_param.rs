use super::*;
use crate::interfaces as web_api_interfaces;
use dsp::{AutomationEvent, AutomationKind};

const DEFAULT_VALUE: &str = "__moliAudioParamDefaultValue";
const VALUE: &str = "__moliAudioParamValue";
const INITIAL_VALUE: &str = "__moliAudioParamInitialValue";
const PENDING_RENDER_VALUE: &str = "__moliAudioParamPendingRenderValue";
const MIN_VALUE: &str = "__moliAudioParamMinValue";
const MAX_VALUE: &str = "__moliAudioParamMaxValue";
const SCHEDULE: &str = "__moliAudioParamSchedule";
const HAS_VALUE_CURVES: &str = "__moliAudioParamHasValueCurves";
const SET_VALUE_EVENT: i32 = 0;
const LINEAR_RAMP_EVENT: i32 = 1;
const EXPONENTIAL_RAMP_EVENT: i32 = 2;
const SET_TARGET_EVENT: i32 = 3;
const VALUE_CURVE_EVENT: i32 = 4;
const AUTOMATION_RATE: &str = "__moliAudioParamAutomationRate";
const FIXED_AUTOMATION_RATE: &str = "__moliAudioParamFixedAutomationRate";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioParam)]
struct AudioParamObjectDeclaration {
    #[webapi(slot = VALUE)]
    value: f64,
    #[webapi(slot = INITIAL_VALUE)]
    initial_value: f64,
    #[webapi(slot = DEFAULT_VALUE)]
    default_value: f64,
    #[webapi(slot = MIN_VALUE)]
    min_value: f64,
    #[webapi(slot = MAX_VALUE)]
    max_value: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioParam, enumerable, signature)]
struct AudioParamPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = value_getter, resolved_setter = value_setter)]
    value: (),
    #[webapi(accessor_property, resolved_getter = default_value)]
    default_value: (),
    #[webapi(accessor_property, resolved_getter = min_value)]
    min_value: (),
    #[webapi(accessor_property, resolved_getter = max_value)]
    max_value: (),
    #[webapi(accessor_property, resolved_getter = automation_rate_getter, resolved_setter = automation_rate_setter)]
    automation_rate: (),
    #[webapi(method, length = 2, resolved_callback = set_value_at_time)]
    set_value_at_time: (),
    #[webapi(method, length = 2, resolved_callback = linear_ramp_to_value_at_time)]
    linear_ramp_to_value_at_time: (),
    #[webapi(method, length = 2, resolved_callback = exponential_ramp_to_value_at_time)]
    exponential_ramp_to_value_at_time: (),
    #[webapi(method, length = 3, resolved_callback = set_target_at_time)]
    set_target_at_time: (),
    #[webapi(method, length = 3, resolved_callback = set_value_curve_at_time)]
    set_value_curve_at_time: (),
    #[webapi(method, length = 1, resolved_callback = cancel_scheduled_values)]
    cancel_scheduled_values: (),
    #[webapi(method, length = 1, resolved_callback = cancel_and_hold_at_time)]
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
    context: v8::Local<'s, v8::Object>,
    value: f64,
    min: f64,
    max: f64,
) -> v8::Local<'s, v8::Object> {
    let value = value as f32 as f64;
    let param =
        AudioParamObjectDeclaration::new(value, value, value, min as f32 as f64, max as f32 as f64)
            .bind(scope)
            .expect("AudioParam declaration should bind");
    graph::set_context(scope, param, context);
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

fn parameter_limits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
) -> (f64, f64) {
    let min = web_audio_number_slot(scope, param, MIN_VALUE).expect("AudioParam minimum");
    let max = web_audio_number_slot(scope, param, MAX_VALUE).expect("AudioParam maximum");
    (min, max)
}

pub(super) fn set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
) {
    let value = clamped_value(scope, param, value);
    set_web_audio_number_slot(scope, param, INITIAL_VALUE, value);
    write_value(scope, param, value);
}

fn clamped_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
) -> f64 {
    let (min, max) = parameter_limits(scope, param);
    f64::from(value).clamp(min, max)
}

fn write_value<'s>(scope: &mut v8::PinScope<'s, '_>, param: v8::Local<'s, v8::Object>, value: f64) {
    set_web_audio_number_slot(scope, param, VALUE, value);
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
        // The DSP applies the parameter limits before staging this sample.
        write_value(scope, param, value);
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
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    read_metadata(scope, instance.target(), rv, VALUE);
}

fn value_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    if let Some(parsed) = webidl::parse_args::<ValueArgs>(scope, &args) {
        schedule_value(scope, instance.target(), parsed.value, 0.0);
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

fn set_value_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<SetValueAtTimeArgs>(scope, &args) else {
        return;
    };
    let param = instance.target();
    if parsed.start_time < 0.0 {
        throw_range_error(scope, "AudioParam start time must not be negative.");
        return;
    }
    if schedule_value(scope, param, parsed.value, parsed.start_time) {
        rv.set(param.into());
    }
}

fn schedule_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
    time: f64,
) -> bool {
    let current_time = graph::current_time(scope, param);
    let time = time.max(current_time);
    let scheduled = schedule_event(
        scope,
        param,
        AutomationEvent {
            time,
            value: f64::from(value),
            kind: AutomationKind::SetValue,
        },
    );
    if scheduled && time == current_time {
        if time == 0.0 {
            set_value(scope, param, value);
        } else {
            let value = clamped_value(scope, param, value);
            write_value(scope, param, value);
        }
    }
    scheduled
}

pub(super) fn set_spatial_values<'s, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    parameters: [v8::Local<'s, v8::Object>; N],
    values: [f32; N],
) {
    // Validate all coordinates before scheduling any of them.
    for &param in &parameters {
        if !get_private_value(scope, param, HAS_VALUE_CURVES)
            .is_some_and(|value| value.boolean_value(scope))
        {
            continue;
        }
        let time = graph::current_time(scope, param);
        let schedule = web_audio_array_slot(scope, param, SCHEDULE).expect("AudioParam schedule");
        for index in 0..schedule.length() {
            let event = stored_event(scope, schedule, index);
            let start = read_event_number(scope, event, 0);
            if curve_contains_time(scope, event, start, time) {
                throw_curve_overlap(scope);
                return;
            }
        }
    }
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
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<LinearRampArgs>(scope, &args) else {
        return;
    };
    if schedule_ramp(
        scope,
        instance.target(),
        parsed.value,
        parsed.end_time,
        false,
    ) {
        rv.set(instance.target().into());
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.exponentialRampToValueAtTime")]
struct ExponentialRampArgs {
    #[webidl(required)]
    value: f32,
    #[webidl(required, converter = "double")]
    end_time: f64,
}

fn exponential_ramp_to_value_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<ExponentialRampArgs>(scope, &args) else {
        return;
    };
    if schedule_ramp(
        scope,
        instance.target(),
        parsed.value,
        parsed.end_time,
        true,
    ) {
        rv.set(instance.target().into());
    }
}

fn schedule_ramp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    value: f32,
    end_time: f64,
    exponential: bool,
) -> bool {
    if end_time < 0.0 {
        throw_range_error(scope, "AudioParam end time must not be negative.");
        return false;
    }
    if exponential && value == 0.0 {
        throw_range_error(scope, "An exponential ramp must end at a nonzero value.");
        return false;
    }
    let current_time = graph::current_time(scope, param);
    let end_time = end_time.max(current_time);
    let initial_value = intrinsic_value(scope, param);
    if current_time > 0.0
        && web_audio_array_slot(scope, param, SCHEDULE).is_none_or(|events| events.length() == 0)
    {
        schedule_event(
            scope,
            param,
            AutomationEvent {
                time: current_time,
                value: initial_value,
                kind: AutomationKind::SetValue,
            },
        );
    }
    let kind = if exponential {
        AutomationKind::ExponentialRamp { initial_value }
    } else {
        AutomationKind::LinearRamp { initial_value }
    };
    schedule_event(
        scope,
        param,
        AutomationEvent {
            time: end_time,
            value: f64::from(value),
            kind,
        },
    )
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
    instance: moli_webapi_declare::WebApiInstance<'s>,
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
    let param = instance.target();
    let start_time = parsed.start_time.max(graph::current_time(scope, param));
    if schedule_event(
        scope,
        param,
        AutomationEvent {
            time: start_time,
            value: f64::from(parsed.target),
            kind: AutomationKind::SetTarget {
                time_constant: parsed.time_constant,
            },
        },
    ) {
        rv.set(param.into());
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam.setValueCurveAtTime")]
struct SetValueCurveArgs {
    #[webidl(required, converter = "raw")]
    values: webidl::Sequence<webidl::Float>,
    #[webidl(required, converter = "double")]
    start_time: f64,
    #[webidl(required, converter = "double")]
    duration: f64,
}

fn set_value_curve_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<SetValueCurveArgs>(scope, &args) else {
        return;
    };
    if parsed.start_time < 0.0 || parsed.duration <= 0.0 {
        throw_range_error(
            scope,
            "An AudioParam curve needs a nonnegative start time and a positive duration.",
        );
        return;
    }
    if parsed.values.0.len() < 2 {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "An AudioParam curve needs at least two values.",
        );
        return;
    }
    let values = parsed.values.0.into_iter().map(|sample| sample.0).collect();
    let param = instance.target();
    let start_time = parsed.start_time.max(graph::current_time(scope, param));
    if schedule_event(
        scope,
        param,
        AutomationEvent {
            time: start_time,
            value: 0.0,
            kind: AutomationKind::ValueCurve {
                values,
                duration: parsed.duration,
                end_time: start_time + parsed.duration,
            },
        },
    ) {
        rv.set(param.into());
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParam")]
struct CancelTimeArgs {
    #[webidl(required, converter = "double")]
    cancel_time: f64,
}

fn cancel_scheduled_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(param) = cancel_events(scope, instance.target(), &args, false) {
        rv.set(param.into());
    }
}

fn cancel_and_hold_at_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(param) = cancel_events(scope, instance.target(), &args, true) {
        rv.set(param.into());
    }
}

fn cancel_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    hold: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let parsed = webidl::parse_args::<CancelTimeArgs>(scope, args)?;
    if parsed.cancel_time < 0.0 {
        throw_range_error(scope, "AudioParam cancellation time must not be negative.");
        return None;
    }
    if let Some(schedule) = web_audio_array_slot(scope, param, SCHEDULE)
        && schedule.length() != 0
    {
        let mut events = read_events(scope, schedule);
        let cancel_time = parsed.cancel_time.max(graph::current_time(scope, param));
        if hold {
            dsp::cancel_and_hold(initial_value(scope, param) as f32, &mut events, cancel_time);
        } else {
            dsp::cancel_scheduled_values(&mut events, cancel_time);
        }
        let has_curves = events
            .iter()
            .any(|event| matches!(event.kind, AutomationKind::ValueCurve { .. }));
        let values: Vec<_> = events
            .into_iter()
            .map(|event| store_event(scope, event).into())
            .collect();
        let schedule = v8::Array::new_with_elements(scope, &values);
        let has_curves = v8::Boolean::new(scope, has_curves);
        set_private_value(scope, param, SCHEDULE, schedule.into());
        set_private_value(scope, param, HAS_VALUE_CURVES, has_curves.into());
    }
    #[cfg(feature = "audio-ext")]
    graph::realtime::gain_changed(scope, param);
    Some(param)
}

fn schedule_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    event: AutomationEvent,
) -> bool {
    let curve_end = match event.kind {
        AutomationKind::ValueCurve { end_time, .. } => Some(end_time),
        _ => None,
    };
    let schedule = web_audio_array_slot(scope, param, SCHEDULE).unwrap_or_else(|| {
        let schedule = v8::Array::new(scope, 0);
        set_private_value(scope, param, SCHEDULE, schedule.into());
        schedule
    });
    let has_curves = get_private_value(scope, param, HAS_VALUE_CURVES)
        .is_some_and(|value| value.boolean_value(scope));
    if curve_end.is_some() || has_curves {
        for index in 0..schedule.length() {
            let scheduled = stored_event(scope, schedule, index);
            let start = read_event_number(scope, scheduled, 0);
            let overlaps_curve = curve_contains_time(scope, scheduled, start, event.time);
            let curve_overlaps_event =
                curve_end.is_some_and(|end| event.time < start && start < end);
            if overlaps_curve || curve_overlaps_event {
                throw_curve_overlap(scope);
                return false;
            }
        }
    }
    let mut index = schedule.length();
    if matches!(event.kind, AutomationKind::SetValue)
        && let Some(last_index) = index.checked_sub(1)
    {
        let last = stored_event(scope, schedule, last_index);
        if read_event_number(scope, last, 0) == event.time
            && read_event_number(scope, last, 2) as i32 == SET_VALUE_EVENT
        {
            // Adjacent steps at the same time collapse to the most recent value.
            index = last_index;
        }
    }
    let stored = store_event(scope, event);
    let index = v8::Integer::new_from_unsigned(scope, index)
        .to_string(scope)
        .expect("native array index should stringify");
    let _ = schedule.create_data_property(scope, index.into(), stored.into());
    if curve_end.is_some() && !has_curves {
        set_private_value(
            scope,
            param,
            HAS_VALUE_CURVES,
            v8::Boolean::new(scope, true).into(),
        );
    }
    #[cfg(feature = "audio-ext")]
    graph::realtime::gain_changed(scope, param);
    true
}

fn curve_contains_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Array>,
    start: f64,
    time: f64,
) -> bool {
    read_event_number(scope, event, 2) as i32 == VALUE_CURVE_EVENT
        && start <= time
        && time < read_event_number(scope, event, 4)
}

fn throw_curve_overlap(scope: &mut v8::PinScope<'_, '_>) {
    throw_dom_exception(
        scope,
        "NotSupportedError",
        9,
        "AudioParam automation events cannot overlap a value curve.",
    );
}

fn store_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: AutomationEvent,
) -> v8::Local<'s, v8::Array> {
    let (kind, detail) = match &event.kind {
        AutomationKind::SetValue => (SET_VALUE_EVENT, 0.0),
        AutomationKind::LinearRamp { initial_value } => (LINEAR_RAMP_EVENT, *initial_value),
        AutomationKind::SetTarget { time_constant } => {
            (SET_TARGET_EVENT, f64::from(*time_constant))
        }
        AutomationKind::ExponentialRamp { initial_value } => {
            (EXPONENTIAL_RAMP_EVENT, *initial_value)
        }
        AutomationKind::ValueCurve { duration, .. } => (VALUE_CURVE_EVENT, *duration),
    };
    let fields = [
        v8::Number::new(scope, event.time).into(),
        v8::Number::new(scope, event.value).into(),
        v8::Integer::new(scope, kind).into(),
        v8::Number::new(scope, detail).into(),
    ];
    if let AutomationKind::ValueCurve {
        values, end_time, ..
    } = event.kind
    {
        let bytes = values
            .iter()
            .flat_map(|sample| sample.to_ne_bytes())
            .collect();
        let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        let samples = v8::ArrayBuffer::with_backing_store(scope, &store);
        let end = v8::Number::new(scope, end_time);
        let [time, value, kind, duration] = fields;
        return v8::Array::new_with_elements(
            scope,
            &[time, value, kind, duration, end.into(), samples.into()],
        );
    }
    v8::Array::new_with_elements(scope, &fields)
}

fn stored_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    schedule: v8::Local<'s, v8::Array>,
    index: u32,
) -> v8::Local<'s, v8::Array> {
    schedule
        .get_index(scope, index)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .expect("AudioParam automation event")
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

fn read_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    schedule: v8::Local<'s, v8::Array>,
) -> Vec<AutomationEvent> {
    (0..schedule.length())
        .map(|index| {
            let event = stored_event(scope, schedule, index);
            let detail = read_event_number(scope, event, 3);
            let kind = match read_event_number(scope, event, 2) as i32 {
                SET_VALUE_EVENT => AutomationKind::SetValue,
                LINEAR_RAMP_EVENT => AutomationKind::LinearRamp {
                    initial_value: detail,
                },
                SET_TARGET_EVENT => AutomationKind::SetTarget {
                    time_constant: detail as f32,
                },
                EXPONENTIAL_RAMP_EVENT => AutomationKind::ExponentialRamp {
                    initial_value: detail,
                },
                VALUE_CURVE_EVENT => {
                    let samples = event
                        .get_index(scope, 5)
                        .and_then(|value| v8::Local::<v8::ArrayBuffer>::try_from(value).ok())
                        .expect("AudioParam value curve samples");
                    let store = samples.get_backing_store();
                    let (bytes, _) = store.as_chunks::<{ size_of::<f32>() }>();
                    let values = bytes
                        .iter()
                        .map(|sample| f32::from_ne_bytes(std::array::from_fn(|i| sample[i].get())))
                        .collect();
                    AutomationKind::ValueCurve {
                        values,
                        duration: detail,
                        end_time: read_event_number(scope, event, 4),
                    }
                }
                _ => unreachable!("AudioParam automation event kind"),
            };
            AutomationEvent {
                time: read_event_number(scope, event, 0),
                value: read_event_number(scope, event, 1),
                kind,
            }
        })
        .collect()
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
    let value = initial_value(scope, param) as f32;
    let default = web_audio_number_slot(scope, param, DEFAULT_VALUE).expect("AudioParam default");
    let (min, max) = parameter_limits(scope, param);
    let k_rate = get_private_value(scope, param, AUTOMATION_RATE)
        .is_some_and(|value| value.strict_equals(v8str(scope, "k-rate").into()));
    let events = web_audio_array_slot(scope, param, SCHEDULE)
        .map(|schedule| read_events(scope, schedule))
        .unwrap_or_default();
    dsp::Param::new(value, default as f32, events, rate, min..=max, k_rate)
}

fn initial_value<'s>(scope: &mut v8::PinScope<'s, '_>, param: v8::Local<'s, v8::Object>) -> f64 {
    web_audio_number_slot(scope, param, INITIAL_VALUE).expect("AudioParam initial value")
}

fn automation_rate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), AUTOMATION_RATE) {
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
    instance: moli_webapi_declare::WebApiInstance<'s>,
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
    let param = instance.target();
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

pub fn detune_param<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let limit = (1200.0_f32 * f32::MAX.log2()) as f64;
    audio_param(scope, context, 0.0, -limit, limit)
}

fn read_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    slot: &'static str,
) {
    let Some(value) = web_audio_number_slot(scope, param, slot) else {
        throw_type_error(scope, "Illegal invocation: expected an AudioParam.");
        return;
    };
    rv.set(v8::Number::new(scope, value).into());
}

fn default_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    read_metadata(scope, instance.target(), rv, DEFAULT_VALUE);
}

fn min_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    read_metadata(scope, instance.target(), rv, MIN_VALUE);
}

fn max_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    read_metadata(scope, instance.target(), rv, MAX_VALUE);
}
