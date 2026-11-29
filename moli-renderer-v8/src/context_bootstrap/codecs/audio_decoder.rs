use moli_webapi::{
    audio_data::{self, AudioDataClonePayload, AudioDataInfo, AudioSampleFormat},
    encoded_chunk::{self, ChunkClonePayload},
};
use moli_webapi_declare::WebApiFunctionTemplate;
use symphonia::core::audio::GenericAudioBufferRef;

use super::{
    ONDEQUEUE, OUTPUT, QUEUE_SIZE, STATE, accept_chunk_type, begin_configure, begin_flush,
    close_codec, close_with_error, codec_task_data,
    config::{Description, codec_is_empty, description_snapshot},
    handler_setter, increment_queue, initialize_codec, invoke_callback, pending_flushes,
    private_resolver, queue_codec_task, queue_size, require_state, reset_codec, schedule_dequeue,
    set_queue_size, slot_getter, support, target,
};
use crate::{
    context_bootstrap::new_dom_exception_value,
    util::{get_private_object, throw_type_error, v8str},
    web_api_interfaces, webidl,
};
use webidl::{SnapshotPrototype, WebIdlDictionarySerialize};

mod aac;
mod flac;
mod mp3;
mod pcm;
mod state;

enum Decoder {
    Pcm {
        encoding: u32,
        sample_rate: u32,
        number_of_channels: u32,
    },
    Aac(aac::Decoder),
    Flac(flac::Decoder),
    Mp3(mp3::Decoder),
}

impl Decoder {
    fn decode(
        &mut self,
        chunk: ChunkClonePayload,
    ) -> Result<Option<AudioDataClonePayload>, &'static str> {
        match self {
            Self::Pcm {
                encoding,
                sample_rate,
                number_of_channels,
            } => pcm::decode(*encoding, *sample_rate, *number_of_channels, chunk)
                .map_err(|()| "Incomplete PCM audio frame."),
            Self::Aac(decoder) => decoder
                .decode(chunk)
                .map(Some)
                .map_err(|()| "Unable to decode the AAC frame."),
            Self::Flac(decoder) => decoder
                .decode(chunk)
                .map(Some)
                .map_err(|()| "Unable to decode the FLAC frame."),
            Self::Mp3(decoder) => decoder
                .decode(chunk)
                .map_err(|()| "Unable to decode the MP3 frame."),
        }
    }
}

fn decoded_audio(
    audio: &GenericAudioBufferRef<'_>,
    timestamp: i64,
    discarded_frames: usize,
) -> Result<AudioDataClonePayload, ()> {
    let channels = audio.spec().channels().count();
    let mut bytes = Vec::new();
    audio.copy_bytes_to_vec_interleaved_as::<f32>(&mut bytes);
    bytes.drain(..discarded_frames * channels * size_of::<f32>());
    Ok(AudioDataClonePayload {
        info: AudioDataInfo {
            format: AudioSampleFormat::F32,
            sample_rate: audio.spec().rate() as f32,
            number_of_frames: u32::try_from(audio.frames() - discarded_frames).map_err(|_| ())?,
            number_of_channels: u32::try_from(channels).map_err(|_| ())?,
            timestamp,
        },
        bytes,
    })
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioDecoder, enumerable)]
struct DecoderPrototype {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, STATE))]
    state: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, QUEUE_SIZE))]
    decode_queue_size: (),
    #[webapi(accessor_property, getter = slot_getter, setter = handler_setter, data = v8str(scope, ONDEQUEUE))]
    ondequeue: (),
    #[webapi(method, length = 1, callback = configure)]
    configure: (),
    #[webapi(method, length = 1, callback = decode)]
    decode: (),
    #[webapi(method, length = 0, returns_promise, callback = flush)]
    flush: (),
    #[webapi(method, length = 0, callback = reset)]
    reset: (),
    #[webapi(method, length = 0, callback = close)]
    close: (),
    #[webapi(static_method, length = 1, returns_promise, callback = is_config_supported)]
    is_config_supported: (),
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioDecoderInit")]
struct DecoderInit {
    #[webidl(required, converter = "callback_function")]
    error: webidl::WebIdlCallbackFunction,
    #[webidl(required, converter = "callback_function")]
    output: webidl::WebIdlCallbackFunction,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioDecoder")]
struct ConstructorArgs {
    #[webidl(required, dictionary)]
    init: DecoderInit,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioDecoderConfig", snapshot)]
struct DecoderConfig<'s> {
    #[webidl(required, converter = "raw", snapshot_order = 0)]
    codec: webidl::DomString16,
    #[webidl(converter = "raw", snapshot_order = 3)]
    #[webidl(snapshot_with = description_snapshot, snapshot_kind = webidl::SnapshotKind::BufferSource)]
    description: Option<Description<'s>>,
    #[webidl(
        required,
        converter = "enforce_range_unsigned_long",
        snapshot_order = 2
    )]
    number_of_channels: u32,
    #[webidl(
        required,
        converter = "enforce_range_unsigned_long",
        snapshot_order = 1
    )]
    sample_rate: u32,
}

impl DecoderConfig<'_> {
    fn validate(&self, scope: &mut v8::PinScope<'_, '_>) -> bool {
        if self.sample_rate == 0
            || self.number_of_channels == 0
            || codec_is_empty(&self.codec)
            || self
                .description
                .as_ref()
                .is_some_and(|description| description.is_detached(scope))
        {
            throw_type_error(scope, "Invalid AudioDecoderConfig.");
            return false;
        }
        true
    }

    fn pcm_encoding(&self) -> Option<u32> {
        if self.description.is_some() {
            return None;
        }
        pcm::encoding_index(&self.codec.0)
    }

    fn create_decoder(&self, scope: &mut v8::PinScope<'_, '_>) -> Option<Decoder> {
        if let Some(encoding) = self.pcm_encoding() {
            Some(Decoder::Pcm {
                encoding,
                sample_rate: self.sample_rate,
                number_of_channels: self.number_of_channels,
            })
        } else if aac::supports_codec(&self.codec.0) {
            let description = self.description.as_ref().map(|data| data.to_vec(scope));
            aac::Decoder::new(description).map(Decoder::Aac)
        } else if flac::supports_codec(&self.codec.0) {
            let description = self.description.as_ref()?.to_vec(scope);
            flac::Decoder::new(&description).map(Decoder::Flac)
        } else if mp3::supports_codec(&self.codec.0) {
            Some(Decoder::Mp3(mp3::Decoder::default()))
        } else {
            None
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioDecoder config")]
struct ConfigureArgs<'s> {
    #[webidl(required, dictionary)]
    config: DecoderConfig<'s>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioDecoder.decode")]
struct DecodeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::EncodedAudioChunk)]
    chunk: v8::Local<'s, v8::Object>,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    DecoderPrototype::initialize_template(scope, template);
    DecoderPrototype::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub(in crate::context_bootstrap) fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "AudioDecoder requires the 'new' operator.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    let receiver = args.this();
    initialize_codec(scope, receiver, parsed.init.error, parsed.init.output);
    state::initialize(scope, receiver);
    rv.set(receiver.into());
}

fn is_config_supported<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(mut parsed) = webidl::parse_args::<ConfigureArgs>(scope, &args) else {
        return;
    };
    if !parsed.config.validate(scope) {
        return;
    }
    let snapshot = parsed
        .config
        .to_js_snapshot(scope, SnapshotPrototype::Ordinary)
        .expect("AudioDecoder configuration snapshot");
    if parsed.config.description.is_some()
        && (aac::supports_codec(&parsed.config.codec.0)
            || flac::supports_codec(&parsed.config.codec.0))
    {
        // Check support using the same copied bytes returned in the snapshot.
        let data = snapshot
            .get(scope, v8str(scope, "description").into())
            .expect("copied AudioDecoderConfig description");
        parsed.config.description = Some(
            webidl::convert::<Description>(
                scope,
                data,
                webidl::Context::argument("AudioDecoderConfig", 1),
            )
            .expect("native AudioDecoderConfig description"),
        );
    }
    let supported = parsed.config.create_decoder(scope).is_some();
    support(scope, snapshot, supported, rv);
}

fn configure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ConfigureArgs>(scope, &args) else {
        return;
    };
    let config = parsed.config;
    if !config.validate(scope) {
        return;
    }
    let target = target(scope, args.this());
    if !begin_configure(scope, target) {
        return;
    }

    let snapshot = config
        .to_js_snapshot(scope, SnapshotPrototype::Null)
        .expect("AudioDecoder configuration snapshot");
    queue_codec_task(scope, target, configure_task, snapshot.into());
}

// Control tasks share a FIFO with the output, error and flush notifications
// they post. Keeping delivery in its own task lets an earlier output callback
// or reset cancel the rest of a generation.
fn configure_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((target, config)) = codec_task_data(scope, args.data()) else {
        return;
    };
    let state = state::get(scope, target);
    if matches!(*state.borrow(), state::Active::ErrorPending) {
        return;
    }
    let snapshot = v8::Local::<v8::Object>::try_from(config).expect("queued AudioDecoderConfig");
    let config = webidl::parse_dictionary_object::<DecoderConfig>(scope, snapshot)
        .expect("native AudioDecoderConfig snapshot");
    if let Some(decoder) = config.create_decoder(scope) {
        *state.borrow_mut() = state::Active::Configured(decoder);
    } else {
        schedule_error(
            scope,
            target,
            "NotSupportedError",
            "Unsupported audio decoder configuration.",
        );
    }
}

fn decode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DecodeArgs>(scope, &args) else {
        return;
    };
    let target = target(scope, args.this());
    if !require_state(scope, target, true) || !accept_chunk_type(scope, target, parsed.chunk) {
        return;
    }
    increment_queue(scope, target);
    queue_codec_task(scope, target, decode_task, parsed.chunk.into());
}

fn decode_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((target, chunk)) = codec_task_data(scope, args.data()) else {
        return;
    };
    let state = state::get(scope, target);
    if !matches!(*state.borrow(), state::Active::Configured(_)) {
        return;
    }
    let size = queue_size(scope, target);
    set_queue_size(scope, target, size - 1);
    schedule_dequeue(scope, target);

    let chunk = v8::Local::try_from(chunk).expect("native audio chunk");
    let chunk = encoded_chunk::audio::clone_payload_from_object(scope, chunk)
        .expect("queued EncodedAudioChunk");
    let result = match &mut *state.borrow_mut() {
        state::Active::Configured(decoder) => decoder.decode(chunk),
        _ => return,
    };
    match result {
        Ok(Some(samples)) => {
            let data =
                audio_data::build_from_clone_payload(scope, samples).expect("decoded AudioData");
            queue_codec_task(scope, target, output_task, data.into());
        }
        Ok(None) => {}
        Err(message) => schedule_error(scope, target, "EncodingError", message),
    }
}

fn output_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some((target, data)) = codec_task_data(scope, args.data()) {
        let callback = get_private_object(scope, target, OUTPUT).expect("audio output callback");
        invoke_callback(scope, callback, data, "AudioDataOutputCallback");
    }
}

fn schedule_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    name: &str,
    message: &str,
) {
    *state::get(scope, target).borrow_mut() = state::Active::ErrorPending;
    let error = new_dom_exception_value(scope, message, name);
    queue_codec_task(scope, target, error_task, error);
}

fn error_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some((target, error)) = codec_task_data(scope, args.data()) {
        close_with_error(scope, target, error);
    }
}

fn flush<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = target(scope, args.this());
    if !require_state(scope, target, true) {
        return;
    }
    let resolver = begin_flush(scope, target);
    queue_codec_task(scope, target, flush_task, resolver.into());
    rv.set(resolver.get_promise(scope).into());
}

fn flush_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((target, resolver)) = codec_task_data(scope, args.data()) else {
        return;
    };
    if matches!(
        *state::get(scope, target).borrow(),
        state::Active::Configured(_)
    ) {
        queue_codec_task(scope, target, finish_flush, resolver);
    }
}

fn finish_flush<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((target, resolver)) = codec_task_data(scope, args.data()) else {
        return;
    };
    if pending_flushes(scope, target).delete(scope, resolver) == Some(true) {
        let _ = private_resolver(resolver).resolve(scope, v8::undefined(scope).into());
    }
}

fn reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    abort(scope, args.this(), false);
}

fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    abort(scope, args.this(), true);
}

fn abort<'s>(scope: &mut v8::PinScope<'s, '_>, receiver: v8::Local<'s, v8::Object>, close: bool) {
    let target = target(scope, receiver);
    if !require_state(scope, target, false) {
        return;
    }
    *state::get(scope, target).borrow_mut() = state::Active::Unconfigured;
    if close {
        let reason = new_dom_exception_value(scope, "AudioDecoder was closed.", "AbortError");
        close_codec(scope, target, reason);
    } else {
        let reason = new_dom_exception_value(scope, "AudioDecoder was reset.", "AbortError");
        reset_codec(scope, target, reason);
    }
}
