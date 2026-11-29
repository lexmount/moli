use moli_webapi::{audio_data, encoded_chunk};
use moli_webapi_declare::WebApiFunctionTemplate;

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
    util::{get_private_object, get_private_value, set_private_value, throw_type_error, v8str},
    web_api_interfaces, webidl,
};
use webidl::{SnapshotPrototype, WebIdlDictionarySerialize};

mod pcm;

const ACTIVE_CONFIG: &str = "__moliAudioDecoderActiveConfig";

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
    initialize_codec(scope, args.this(), parsed.init.error, parsed.init.output);
    rv.set(args.this().into());
}

fn is_config_supported<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ConfigureArgs>(scope, &args) else {
        return;
    };
    if !parsed.config.validate(scope) {
        return;
    }
    let supported = parsed.config.pcm_encoding().is_some();
    let snapshot = parsed
        .config
        .to_js_snapshot(scope, SnapshotPrototype::Ordinary)
        .expect("AudioDecoder configuration snapshot");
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

    let data = if let Some(encoding) = config.pcm_encoding() {
        let values = [encoding, config.sample_rate, config.number_of_channels]
            .map(|value| v8::Integer::new_from_unsigned(scope, value).into());
        v8::Array::new_with_elements(scope, &values).into()
    } else {
        v8::null(scope).into()
    };
    queue_codec_task(scope, target, configure_task, data);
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
    // Null marks a failed configuration or decode with a close task pending.
    if get_private_value(scope, target, ACTIVE_CONFIG).is_some_and(|config| config.is_null()) {
        return;
    }
    if config.is_null() {
        schedule_error(
            scope,
            target,
            "NotSupportedError",
            "Unsupported audio decoder configuration.",
        );
    } else {
        set_private_value(scope, target, ACTIVE_CONFIG, config);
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

fn active_config<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    v8::Local::try_from(get_private_value(scope, target, ACTIVE_CONFIG)?).ok()
}

fn decode_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((target, chunk)) = codec_task_data(scope, args.data()) else {
        return;
    };
    let Some(config) = active_config(scope, target) else {
        return;
    };
    let size = queue_size(scope, target);
    set_queue_size(scope, target, size - 1);
    schedule_dequeue(scope, target);

    let [encoding, sample_rate, number_of_channels] = [0, 1, 2].map(|index| {
        config
            .get_index(scope, index)
            .and_then(|value| value.uint32_value(scope))
            .expect("active PCM decoder configuration")
    });
    let chunk = v8::Local::try_from(chunk).expect("native audio chunk");
    let chunk = encoded_chunk::audio::clone_payload_from_object(scope, chunk)
        .expect("queued EncodedAudioChunk");
    match pcm::decode(encoding, sample_rate, number_of_channels, chunk) {
        Ok(Some(samples)) => {
            let data = audio_data::build_from_clone_payload(scope, samples)
                .expect("decoded PCM AudioData");
            queue_codec_task(scope, target, output_task, data.into());
        }
        Ok(None) => {}
        Err(()) => schedule_error(
            scope,
            target,
            "EncodingError",
            "Incomplete PCM audio frame.",
        ),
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
    set_private_value(scope, target, ACTIVE_CONFIG, v8::null(scope).into());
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
    if active_config(scope, target).is_some() {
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
    set_private_value(scope, target, ACTIVE_CONFIG, v8::undefined(scope).into());
    if close {
        let reason = new_dom_exception_value(scope, "AudioDecoder was closed.", "AbortError");
        close_codec(scope, target, reason);
    } else {
        let reason = new_dom_exception_value(scope, "AudioDecoder was reset.", "AbortError");
        reset_codec(scope, target, reason);
    }
}
