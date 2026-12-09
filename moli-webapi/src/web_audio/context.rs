//! BaseAudioContext state shared by realtime and offline contexts.
//! The embedder manages the owning document, Worklet workers and event delivery.

use super::*;
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BaseAudioContext, enumerable)]
pub(super) struct BaseAudioContextMetadata {
    #[webapi(accessor_property, getter = destination_getter)]
    destination: (),
    #[webapi(accessor_property = "sampleRate", getter = sample_rate_getter)]
    sample_rate: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OfflineAudioContext, enumerable)]
pub(super) struct OfflineAudioContextMetadata {
    #[webapi(accessor_property, getter = offline_length_getter)]
    length: (),
}

pub const AUDIO_CONTEXT_DESTINATION_SLOT: &str = "__moliAudioContextDestination";

const RENDER_QUANTUM_SIZE: &str = "__moliAudioRenderQuantumSize";

pub(super) const REALTIME_SAMPLE_RATE: f64 = 44_100.0;

fn destination_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = get_private_value(scope, args.this(), AUDIO_CONTEXT_DESTINATION_SLOT) {
        rv.set(value);
    }
}

fn sample_rate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_double(audio_context_sample_rate(scope, args.this()));
}

fn offline_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = get_private_value(scope, args.this(), OFFLINE_AUDIO_LENGTH_SLOT) {
        rv.set(value);
    }
}

pub(super) fn render_quantum_size_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_uint32(render_quantum(scope, args.this()) as u32);
}

fn render_quantum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> usize {
    web_audio_number_slot(scope, context, RENDER_QUANTUM_SIZE)
        .unwrap_or(f64::from(dsp::format::DEFAULT_RENDER_QUANTUM)) as usize
}
