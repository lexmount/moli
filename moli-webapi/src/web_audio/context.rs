//! BaseAudioContext state shared by realtime and offline contexts.
//! The embedder manages the owning document, Worklet workers and event delivery.

use super::*;
use crate::event_target::SIMPLE_EVENT_TARGET_LISTENERS_SLOT;
use moli_webapi_declare::WebApiInstance;
use offline_context_options::{
    RenderSizeCategory, RenderSizeHint, parse_offline_audio_context_options,
};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BaseAudioContext, enumerable, signature)]
pub(super) struct BaseAudioContextMetadata {
    #[webapi(accessor_property, resolved_getter = destination_getter)]
    destination: (),
    #[webapi(accessor_property = "sampleRate", resolved_getter = sample_rate_getter)]
    sample_rate: (),
    #[webapi(accessor_property, resolved_getter = listener::get)]
    listener: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OfflineAudioContext, enumerable, signature)]
pub(super) struct OfflineAudioContextMetadata {
    #[webapi(accessor_property, resolved_getter = offline_length_getter)]
    length: (),
}

const AUDIO_CONTEXT_DESTINATION_SLOT: &str = "__moliAudioContextDestination";
const AUDIO_CONTEXT_STATE_SLOT: &str = "__moliAudioContextState";
const AUDIO_CONTEXT_TIME_SLOT: &str = "__moliAudioContextTime";
const OFFLINE_AUDIO_RENDERED_SLOT: &str = "__moliOfflineAudioRendered";

const RENDER_QUANTUM_SIZE: &str = "__moliAudioRenderQuantumSize";

pub(super) const REALTIME_SAMPLE_RATE: f64 = 44_100.0;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioContext)]
struct AudioContextObjectDeclaration<'scope> {
    #[webapi(slot = AUDIO_CONTEXT_STATE_SLOT)]
    state: &'static str,
    #[webapi(slot = AUDIO_CONTEXT_DESTINATION_SLOT)]
    destination: v8::Local<'scope, v8::Object>,
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::OfflineAudioContext)]
struct OfflineAudioContextObjectDeclaration<'scope> {
    #[webapi(slot = OFFLINE_AUDIO_LENGTH_SLOT)]
    internal_length: f64,
    #[webapi(slot = OFFLINE_AUDIO_SAMPLE_RATE_SLOT)]
    internal_sample_rate: f64,
    #[webapi(slot = OFFLINE_AUDIO_CHANNEL_COUNT_SLOT)]
    channel_count: f64,
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),
    #[webapi(slot = AUDIO_CONTEXT_DESTINATION_SLOT)]
    destination: v8::Local<'scope, v8::Object>,
}

#[derive(webidl::WebIdlEnum)]
#[webidl(name = "AudioContextLatencyCategory", rename_all = "lowercase")]
enum LatencyCategory {
    Interactive,
    Balanced,
    Playback,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioContextOptions")]
struct AudioContextOptions {
    #[webidl(name = "latencyHint", with = latency_hint_member)]
    _latency_hint: (),
    #[webidl(with = render_size_member)]
    render_size_hint: RenderSizeHint,
    sample_rate: Option<f32>,
}

// The output has a single buffering mode. Still convert the hint in dictionary
// order so invalid categories, non-finite latencies and getter errors propagate.
fn latency_hint_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Result<(), webidl::WebIdlError> {
    use webidl::WebIdlConverter;

    let context = webidl::Context::member("AudioContextOptions", name);
    let Some(value) = webidl::property_result(scope, object, name, context)?
        .filter(|value| !value.is_undefined())
    else {
        return Ok(());
    };
    if value.is_number() {
        webidl::Double::convert(scope, value, context, &())?;
    } else {
        webidl::EnumValue::<LatencyCategory>::convert(scope, value, context, &())?;
    }
    Ok(())
}

fn render_size_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Result<RenderSizeHint, webidl::WebIdlError> {
    offline_context_options::parse_render_size_hint(scope, object, name, "AudioContextOptions")
}

fn initialize_render_quantum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    sample_rate: f32,
    hint: RenderSizeHint,
) -> Option<()> {
    let requested = match hint {
        RenderSizeHint::Category(RenderSizeCategory::Default | RenderSizeCategory::Hardware) => {
            None
        }
        RenderSizeHint::Frames(frames) => Some(frames),
    };
    let Some(quantum) = dsp::format::render_quantum(sample_rate, requested) else {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Unsupported audio render quantum size.",
        );
        return None;
    };
    set_web_audio_number_slot(scope, context, RENDER_QUANTUM_SIZE, f64::from(quantum));
    Some(())
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioContext")]
struct AudioContextArgs {
    #[webidl(dictionary)]
    options: AudioContextOptions,
}

pub fn initialize_realtime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'AudioContext': Please use the 'new' operator.",
        );
        return None;
    }

    let options = webidl::parse_args::<AudioContextArgs>(scope, args)?.options;
    let sample_rate = options.sample_rate.unwrap_or(REALTIME_SAMPLE_RATE as f32);
    if !format::validate(scope, 2, 1, sample_rate) {
        return None;
    }
    let context = args.this();
    initialize_render_quantum(scope, context, sample_rate, options.render_size_hint)?;
    let sample_rate = f64::from(sample_rate);
    set_web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT, sample_rate);
    let destination = audio_destination_node(scope, context);
    AudioContextObjectDeclaration::new("running", destination)
        .initialize(scope, context)
        .expect("AudioContext declaration should initialize object");
    Some(context)
}

pub fn initialize_offline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !args.is_construct_call() {
        throw_type_error(scope, "OfflineAudioContext requires new.");
        return None;
    }
    let options = parse_offline_audio_context_options(scope, args)?;
    if !format::validate(
        scope,
        options.number_of_channels,
        options.length,
        options.sample_rate,
    ) {
        return None;
    }
    let context = args.this();
    initialize_render_quantum(
        scope,
        context,
        options.sample_rate,
        options.render_size_hint,
    )?;
    let destination = audio_destination_node(scope, context);
    let length = f64::from(options.length);
    let sample_rate = f64::from(options.sample_rate);
    OfflineAudioContextObjectDeclaration::new(
        length,
        sample_rate,
        f64::from(options.number_of_channels),
        destination,
    )
    .initialize(scope, context)
    .expect("OfflineAudioContext declaration should initialize object");
    Some(context)
}

fn destination_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), AUDIO_CONTEXT_DESTINATION_SLOT)
    {
        rv.set(value);
    }
}

fn sample_rate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_double(audio_context_sample_rate(scope, instance.target()));
}

fn offline_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), OFFLINE_AUDIO_LENGTH_SLOT) {
        rv.set(value);
    }
}

pub(super) fn render_quantum_size_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_uint32(render_quantum(scope, instance.target()) as u32);
}

fn render_quantum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> usize {
    web_audio_number_slot(scope, context, RENDER_QUANTUM_SIZE)
        .unwrap_or(f64::from(dsp::format::DEFAULT_RENDER_QUANTUM)) as usize
}

pub fn current_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_double(current_time(scope, instance.target()));
}

pub(super) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> f64 {
    #[cfg(feature = "audio-ext")]
    if let Some(time) = graph::realtime::current_time(scope, context) {
        return time;
    }
    web_audio_number_slot(scope, context, AUDIO_CONTEXT_TIME_SLOT).unwrap_or(0.0)
}

pub fn state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    owner_active: bool,
) -> v8::Local<'s, v8::Value> {
    if let Some(state) = get_private_value(scope, context, AUDIO_CONTEXT_STATE_SLOT) {
        return state;
    }
    let closed =
        !owner_active || get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some();
    v8str(scope, if closed { "closed" } else { "suspended" }).into()
}

pub fn close_realtime<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    #[cfg(feature = "audio-ext")]
    if let Some(time) = graph::realtime::close(scope, context) {
        set_web_audio_number_slot(scope, context, AUDIO_CONTEXT_TIME_SLOT, time);
    }
    set_realtime_state(scope, context, "closed");
}

pub(super) fn set_realtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    state: &'static str,
) {
    set_private_value(
        scope,
        context,
        AUDIO_CONTEXT_STATE_SLOT,
        v8str(scope, state).into(),
    );
}

pub fn render_offline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<graph::OfflineRender<'s>> {
    if get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some() {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Offline audio has already rendered.",
        );
        return None;
    }
    let quantum = render_quantum(scope, context);
    let rendered = graph::render_offline(scope, context, quantum)?;
    set_web_audio_number_slot(scope, context, AUDIO_CONTEXT_TIME_SLOT, rendered.duration);
    set_private_value(
        scope,
        context,
        OFFLINE_AUDIO_RENDERED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    Some(rendered)
}

pub(super) fn quantum_duration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> f64 {
    render_quantum(scope, context) as f64 / audio_context_sample_rate(scope, context)
}

pub fn base_latency_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    // The output processes one render quantum at a time.
    rv.set_double(quantum_duration(scope, instance.target()));
}
