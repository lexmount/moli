//! Web Audio node values, graph state and bindings for offline rendering.
//! Context scheduling, Worklet workers and DOM ownership stay with the embedder.

use crate::interfaces as web_api_interfaces;
use moli_audio::dsp;
use moli_v8_util::{
    get_private_value, set_private_value, throw_range_error, throw_type_error, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject, WebApiObjectDeclaration};
use moli_webidl as webidl;

pub mod analyser;
pub mod audio_param;
pub mod biquad;
pub mod buffer;
pub mod channel_nodes;
pub mod compressor;
pub mod context;
pub mod convolver;
mod filter_response;
pub mod format;
pub mod gain;
pub mod graph;
pub mod iir;
pub mod listener;
pub mod media_element_source;
pub mod node;
pub mod offline_context_options;
pub mod oscillator;
pub mod panner;
pub mod param_nodes;
pub mod periodic_wave;
pub mod source;
pub mod wave_shaper;
pub mod worklet_param_map;

use audio_param::{audio_param, detune_param};
pub const OFFLINE_AUDIO_LENGTH_SLOT: &str = "__moliOfflineAudioLength";
pub const OFFLINE_AUDIO_SAMPLE_RATE_SLOT: &str = "__moliOfflineAudioSampleRate";
pub const OFFLINE_AUDIO_CHANNEL_COUNT_SLOT: &str = "__moliOfflineAudioChannelCount";
pub const OFFLINE_AUDIO_RENDERED_SLOT: &str = "__moliOfflineAudioRendered";
pub const AUDIO_CONTEXT_CURRENT_TIME_SLOT: &str = "__moliAudioContextCurrentTime";
pub const DEFAULT_AUDIO_RENDER_QUANTUM: u32 = dsp::format::DEFAULT_RENDER_QUANTUM;
const REALTIME_AUDIO_STARTED_AT_SLOT: &str = "__moliRealtimeAudioStartedAt";
const REALTIME_RENDERED_FRAME_SLOT: &str = "__moliRealtimeAudioRenderedFrame";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BaseAudioContext, enumerable)]
struct BaseAudioContextNodeFactoryDeclaration {
    #[webapi(accessor_property, resolved_getter = context::render_quantum_size_getter)]
    render_quantum_size: (),
    #[webapi(method, length = 3, callback = buffer::create)]
    create_buffer: (),
    #[webapi(method, length = 0, resolved_callback = wave_shaper::create)]
    create_wave_shaper: (),
    #[webapi(method, length = 0, resolved_callback = convolver::create)]
    create_convolver: (),
    #[webapi(method = "createIIRFilter", length = 2, resolved_callback = iir::create)]
    create_iir_filter: (),
    #[webapi(method, length = 2, resolved_callback = periodic_wave::create)]
    create_periodic_wave: (),
    #[webapi(method, length = 0, resolved_callback = channel_nodes::create_channel_merger)]
    create_channel_merger: (),
    #[webapi(method, length = 0, resolved_callback = channel_nodes::create_channel_splitter)]
    create_channel_splitter: (),
    #[webapi(method, length = 0, resolved_callback = param_nodes::create_delay)]
    create_delay: (),
    #[webapi(method, length = 0, resolved_callback = param_nodes::create_stereo_panner)]
    create_stereo_panner: (),
    #[webapi(method, length = 0, resolved_callback = source::create_buffer_source)]
    create_buffer_source: (),
    #[webapi(method, length = 0, resolved_callback = source::create_constant_source)]
    create_constant_source: (),

    #[webapi(method = "createBiquadFilter", length = 0, resolved_callback = biquad::create_biquad_filter)]
    create_biquad_filter: (),

    #[webapi(method = "createPanner", length = 0, resolved_callback = panner::create)]
    create_panner: (),

    #[webapi(method = "createGain", length = 0, resolved_callback = gain::create)]
    create_gain: (),

    #[webapi(method = "createPanner", length = 0, callback = panner::create)]
    create_panner: (),

    #[webapi(
        method = "createOscillator",
        length = 0,
        resolved_callback = oscillator::create
    )]
    create_oscillator: (),

    #[webapi(
        method = "createDynamicsCompressor",
        length = 0,
        resolved_callback = compressor::create
    )]
    create_dynamics_compressor: (),

    #[webapi(
        method = "createAnalyser",
        length = 0,
        resolved_callback = analyser::create
    )]
    create_analyser: (),
}

/// Installs the native node factories shared by renderer and standalone realms.
pub fn install_base_audio_context_node_factories<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    BaseAudioContextNodeFactoryDeclaration::initialize_prototype_template(scope, prototype);
}

#[derive(Default, WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioDestinationNode)]
struct AudioDestinationNodeObjectDeclaration {}

fn audio_node_connect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(destination) = graph::connect(scope, instance.target(), &args) {
        rv.set(destination.into());
    }
}

fn audio_node_disconnect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    graph::disconnect(scope, instance.target(), &args);
}

pub fn audio_context_sample_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> f64 {
    // Both context types retain the native rate independently of JS overrides.
    web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT)
        .unwrap_or(context::REALTIME_SAMPLE_RATE)
}

pub fn audio_context_current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> f64 {
    #[cfg(feature = "audio-ext")]
    if let Some(time) = graph::realtime::current_time(scope, context) {
        return time;
    }
    if let Some(frame) = web_audio_number_slot(scope, context, REALTIME_RENDERED_FRAME_SLOT) {
        return frame / audio_context_sample_rate(scope, context);
    }
    audio_clock_time(scope, context)
}

fn audio_clock_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> f64 {
    let time =
        web_audio_number_slot(scope, context, AUDIO_CONTEXT_CURRENT_TIME_SLOT).unwrap_or_default();
    let Some(started_at) = web_audio_number_slot(scope, context, REALTIME_AUDIO_STARTED_AT_SLOT)
    else {
        return time;
    };
    // The headless output clock advances at the default render quantum cadence.
    let quantum_duration =
        f64::from(DEFAULT_AUDIO_RENDER_QUANTUM) / audio_context_sample_rate(scope, context);
    let elapsed = moli_time::monotonic_timestamp_seconds() - started_at;
    time + (elapsed / quantum_duration).floor() * quantum_duration
}

pub fn realtime_clock_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> usize {
    let quantum = DEFAULT_AUDIO_RENDER_QUANTUM as usize;
    let frames = audio_clock_time(scope, context) * audio_context_sample_rate(scope, context);
    let quanta = (frames / quantum as f64).round() as usize;
    quanta.min(usize::MAX / quantum) * quantum
}

pub fn set_realtime_rendered_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    frame: Option<usize>,
) {
    let value = match frame {
        Some(frame) => v8::Number::new(scope, frame as f64).into(),
        None => v8::undefined(scope).into(),
    };
    set_private_value(scope, context, REALTIME_RENDERED_FRAME_SLOT, value);
}

pub fn set_realtime_audio_clock_running<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    running: bool,
) {
    if running {
        set_web_audio_number_slot(
            scope,
            context,
            REALTIME_AUDIO_STARTED_AT_SLOT,
            moli_time::monotonic_timestamp_seconds(),
        );
    } else {
        let time = audio_context_current_time(scope, context);
        set_web_audio_number_slot(scope, context, AUDIO_CONTEXT_CURRENT_TIME_SLOT, time);
        set_private_value(
            scope,
            context,
            REALTIME_AUDIO_STARTED_AT_SLOT,
            v8::undefined(scope).into(),
        );
    }
}

pub fn web_audio_number_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<f64> {
    get_private_value(scope, object, slot).and_then(|value| value.number_value(scope))
}

pub fn web_audio_object_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub fn web_audio_array_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Array>> {
    get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
}

pub fn set_web_audio_number_slot(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: f64,
) {
    let value = v8::Number::new(scope, value);
    set_private_value(scope, object, slot, value.into());
}

fn audio_destination_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let node = AudioDestinationNodeObjectDeclaration::default()
        .bind(scope)
        .expect("AudioDestinationNode declaration should bind");
    graph::initialize_node(scope, node, context);
    graph::set_destination(scope, context, node);
    node
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    node::install(scope, template, interface_name);
    param_nodes::install(scope, template, interface_name);
    source::install(scope, template, interface_name);
    match interface_name {
        "BaseAudioContext" => {
            let prototype = template.prototype_template(scope);
            context::BaseAudioContextMetadata::initialize_prototype_template(scope, prototype);
        }
        "OfflineAudioContext" => {
            let prototype = template.prototype_template(scope);
            context::OfflineAudioContextMetadata::initialize_prototype_template(scope, prototype);
        }
        "AudioBuffer" => buffer::install(scope, template),
        "WaveShaperNode" => wave_shaper::install(scope, template),
        "ConvolverNode" => convolver::install(scope, template),
        "IIRFilterNode" => iir::install(scope, template),
        "OscillatorNode" => oscillator::install(scope, template),
        "PannerNode" => panner::install(scope, template),
        "AudioParam" => audio_param::install(scope, template),
        "AudioParamMap" => worklet_param_map::install(scope, template.prototype_template(scope)),
        "AudioListener" => listener::install(scope, template),
        "BiquadFilterNode" => biquad::install(scope, template),
        "GainNode" => gain::install(scope, template),
        "MediaElementAudioSourceNode" => media_element_source::install(scope, template),
        "AnalyserNode" => analyser::install(scope, template.prototype_template(scope)),
        "DynamicsCompressorNode" => compressor::install(scope, template.prototype_template(scope)),
        _ => {}
    }
}

/// Embedder callbacks for media ownership and scheduling realtime graph changes.
pub struct AudioRuntime {
    pub initialize_media_source: for<'s, 'i> fn(
        &mut v8::PinScope<'s, 'i>,
        Option<v8::Local<'s, v8::Object>>,
        v8::Local<'s, v8::Object>,
        v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Object>>,
    pub realtime_graph_changed:
        Option<for<'s, 'i> fn(&mut v8::PinScope<'s, 'i>, v8::Local<'s, v8::Object>)>,
}

pub fn install_runtime(scope: &mut v8::PinScope<'_, '_>, runtime: AudioRuntime) {
    scope
        .get_current_context()
        .set_slot(std::rc::Rc::new(runtime));
}

fn throw_dom_exception(
    scope: &mut v8::PinScope<'_, '_>,
    name: &'static str,
    _code: u16,
    message: &str,
) {
    crate::embedding::throw_dom_exception_value(scope, message, name);
}
