//! BaseAudioContext state shared by realtime and offline contexts.
//! The embedder manages the owning document, Worklet workers and event delivery.

use super::*;
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BaseAudioContext, enumerable)]
pub(super) struct BaseAudioContextMetadata {
    #[webapi(accessor_property, resolved_getter = destination_getter)]
    destination: (),
    #[webapi(accessor_property = "sampleRate", resolved_getter = sample_rate_getter)]
    sample_rate: (),
    #[webapi(accessor_property, resolved_getter = listener::get)]
    listener: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OfflineAudioContext, enumerable)]
pub(super) struct OfflineAudioContextMetadata {
    #[webapi(accessor_property, resolved_getter = offline_length_getter)]
    length: (),
}

pub const AUDIO_CONTEXT_DESTINATION_SLOT: &str = "__moliAudioContextDestination";

const RENDER_QUANTUM_SIZE: &str = "__moliAudioRenderQuantumSize";

pub(super) const REALTIME_SAMPLE_RATE: f64 = 44_100.0;

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioContextOptions")]
struct AudioContextOptions {
    sample_rate: Option<f32>,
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
    let sample_rate = f64::from(sample_rate);
    let context = args.this();
    set_web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT, sample_rate);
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
