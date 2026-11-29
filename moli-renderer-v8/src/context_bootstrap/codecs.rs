//! WebCodecs state, task delivery and video codec bindings.

use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

use super::{
    events::initialize_event_object, media_queries, new_dom_exception_value,
    throw_dom_exception_value,
};
use crate::{
    callback_invocation::{CallbackInvocation, CallbackInvocationOutcome, CallbackInvoker},
    exception_reporting::CallbackExceptionLogLevel,
    host::report_event_callback_exception,
    util::{
        context_host_ptr_from_global_bridge, get_private_object, get_private_value,
        set_private_value, throw_type_error, v8str,
    },
    v8_traced_webidl_callback::V8TracedWebIdlCallbackFunction,
    web_api_interfaces, webidl,
};

use webidl::{SnapshotPrototype, WebIdlDictionarySerialize};

mod audio_decoder;
mod config;

pub(super) use audio_decoder::constructor as audio_decoder_constructor;

const STATE: &str = "__moliVideoCodecState";
const QUEUE_SIZE: &str = "__moliVideoCodecQueueSize";
const ERROR: &str = "__moliVideoCodecErrorCallback";
const OUTPUT: &str = "__moliVideoCodecOutputCallback";
const FLUSHES: &str = "__moliVideoCodecPendingFlushes";
const GENERATION: &str = "__moliVideoCodecGeneration";
const KEY_REQUIRED: &str = "__moliVideoCodecKeyRequired";
const ONDEQUEUE: &str = "__moliVideoCodecOndequeue";
const DEQUEUE_SCHEDULED: &str = "__moliVideoCodecDequeueScheduled";

#[derive(WebApiObject)]
#[webapi(plain)]
struct CodecSlots<'s> {
    #[webapi(slot = STATE, value = "unconfigured")]
    state: (),
    #[webapi(slot = QUEUE_SIZE, init = 0)]
    queue_size: (),
    #[webapi(slot = ERROR)]
    error: v8::Local<'s, v8::Object>,
    #[webapi(slot = OUTPUT)]
    output: v8::Local<'s, v8::Object>,
    #[webapi(slot = FLUSHES)]
    flushes: v8::Local<'s, v8::Set>,
    #[webapi(slot = GENERATION)]
    generation: v8::Local<'s, v8::Object>,
    #[webapi(slot = KEY_REQUIRED, init = true)]
    key_required: (),
    #[webapi(slot = ONDEQUEUE, init = "null")]
    ondequeue: (),
    #[webapi(slot = DEQUEUE_SCHEDULED, init = false)]
    dequeue_scheduled: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::VideoDecoder, enumerable)]
struct DecoderPrototype {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, STATE))]
    state: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, QUEUE_SIZE))]
    decode_queue_size: (),
    #[webapi(accessor_property, getter = slot_getter, setter = handler_setter, data = v8str(scope, ONDEQUEUE))]
    ondequeue: (),
    #[webapi(method, length = 1, callback = configure_decoder)]
    configure: (),
    #[webapi(method, length = 1, callback = decode)]
    decode: (),
    #[webapi(method, length = 0, returns_promise, callback = flush)]
    flush: (),
    #[webapi(method, length = 0, callback = reset)]
    reset: (),
    #[webapi(method, length = 0, callback = close)]
    close: (),
    #[webapi(static_method, length = 1, returns_promise, callback = decoder_support)]
    is_config_supported: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::VideoEncoder, enumerable)]
struct EncoderPrototype {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, STATE))]
    state: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, QUEUE_SIZE))]
    encode_queue_size: (),
    #[webapi(accessor_property, getter = slot_getter, setter = handler_setter, data = v8str(scope, ONDEQUEUE))]
    ondequeue: (),
    #[webapi(method, length = 1, callback = configure_encoder)]
    configure: (),
    #[webapi(method, length = 1, callback = encode)]
    encode: (),
    #[webapi(method, length = 0, returns_promise, callback = flush)]
    flush: (),
    #[webapi(method, length = 0, callback = reset)]
    reset: (),
    #[webapi(method, length = 0, callback = close)]
    close: (),
    #[webapi(static_method, length = 1, returns_promise, callback = encoder_support)]
    is_config_supported: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    match name {
        "AudioDecoder" => audio_decoder::install(scope, template),
        "VideoDecoder" => {
            DecoderPrototype::initialize_template(scope, template);
            DecoderPrototype::initialize_prototype_template(
                scope,
                template.prototype_template(scope),
            );
        }
        "VideoEncoder" => {
            EncoderPrototype::initialize_template(scope, template);
            EncoderPrototype::initialize_prototype_template(
                scope,
                template.prototype_template(scope),
            );
        }
        _ => (),
    }
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "VideoCodecInit")]
struct CodecInit {
    #[webidl(required, converter = "callback_function")]
    error: webidl::WebIdlCallbackFunction,
    #[webidl(required, converter = "callback_function")]
    output: webidl::WebIdlCallbackFunction,
}
#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoCodec")]
struct ConstructorArgs {
    #[webidl(required, dictionary)]
    init: CodecInit,
}
#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoDecoder config")]
struct DecoderArgs<'s> {
    #[webidl(required, dictionary)]
    config: config::DecoderConfig<'s>,
}
#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoEncoder config")]
struct EncoderArgs {
    #[webidl(required, dictionary)]
    config: config::EncoderConfig,
}
#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoDecoder.decode")]
struct DecodeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::EncodedVideoChunk)]
    chunk: v8::Local<'s, v8::Object>,
}
#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoEncoder.encode")]
struct EncodeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::VideoFrame)]
    frame: v8::Local<'s, v8::Object>,
    #[webidl(dictionary, default = config::EncodeOptions::default())]
    _options: config::EncodeOptions,
}

pub(super) fn decoder_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    constructor(scope, args, rv);
}
pub(super) fn encoder_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    constructor(scope, args, rv);
}
fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "A VideoCodec constructor requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    initialize_codec(scope, args.this(), parsed.init.error, parsed.init.output);
    rv.set(args.this().into());
}

fn initialize_codec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    codec: v8::Local<'s, v8::Object>,
    error: webidl::WebIdlCallbackFunction,
    output: webidl::WebIdlCallbackFunction,
) {
    let error = V8TracedWebIdlCallbackFunction::new(scope, error).into_object();
    let output = V8TracedWebIdlCallbackFunction::new(scope, output).into_object();
    CodecSlots::new(error, output, v8::Set::new(scope), v8::Object::new(scope))
        .initialize(scope, codec)
        .expect("WebCodecs slots");
    media_queries::initialize_simple_event_target(scope, codec);
}
fn target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    moli_webapi_declare::web_api_object_target(scope, receiver)
        .expect("validated VideoCodec receiver")
}
fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = target(scope, args.this());
    let slot = args.data().to_rust_string_lossy(scope);
    rv.set(get_private_value(scope, target, &slot).expect("VideoCodec slot"));
}
fn handler_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = target(scope, args.this());
    media_queries::simple_object_event_set_handler(
        scope,
        target,
        "dequeue",
        ONDEQUEUE,
        args.get(0),
    );
}
fn has_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    state: &'static str,
) -> bool {
    get_private_value(scope, target, STATE)
        .expect("VideoCodec state")
        .strict_equals(v8str(scope, state).into())
}
fn require_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    configured: bool,
) -> bool {
    if has_state(scope, target, "closed") || (configured && !has_state(scope, target, "configured"))
    {
        throw_dom_exception_value(
            scope,
            "The codec is not in the required state.",
            "InvalidStateError",
        );
        return false;
    }
    true
}
fn configure_decoder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DecoderArgs>(scope, &args) else {
        return;
    };
    if !parsed.config.is_valid(scope) {
        throw_type_error(scope, "Invalid VideoDecoderConfig.");
        return;
    }
    let target = target(scope, args.this());
    configure(scope, target);
}
fn configure_encoder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<EncoderArgs>(scope, &args) else {
        return;
    };
    if !parsed.config.is_valid() {
        throw_type_error(scope, "Invalid VideoEncoderConfig.");
        return;
    }
    let target = target(scope, args.this());
    configure(scope, target);
}
fn configure<'s>(scope: &mut v8::PinScope<'s, '_>, target: v8::Local<'s, v8::Object>) {
    if begin_configure(scope, target) {
        let payload = v8::undefined(scope).into();
        queue_codec_task(scope, target, configuration_task, payload);
    }
}

fn begin_configure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> bool {
    if !require_state(scope, target, false) {
        return false;
    }
    set_private_value(scope, target, STATE, v8str(scope, "configured").into());
    require_next_key_chunk(scope, target);
    true
}

fn require_next_key_chunk<'s>(scope: &mut v8::PinScope<'s, '_>, target: v8::Local<'s, v8::Object>) {
    set_private_value(
        scope,
        target,
        KEY_REQUIRED,
        v8::Boolean::new(scope, true).into(),
    );
}

fn queue_codec_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    payload: v8::Local<'s, v8::Value>,
) {
    let generation = get_private_value(scope, target, GENERATION).expect("codec generation");
    let data = v8::Array::new_with_elements(scope, &[target.into(), generation, payload]);
    let context = target
        .get_creation_context(scope)
        .expect("codec owner realm");
    let scope = &mut v8::ContextScope::new(scope, context);
    let task = v8::Function::builder(callback)
        .data(data.into())
        .build(scope)
        .expect("codec task");
    queue_task(scope, task);
}

fn queue_task<'s>(scope: &mut v8::PinScope<'s, '_>, task: v8::Local<'s, v8::Function>) {
    if crate::worker::queue_worker_codec_task(scope, task) {
        return;
    }
    let host =
        context_host_ptr_from_global_bridge(scope).expect("codec Window or worker task owner");
    unsafe { &mut *host }.queue_internal_task(scope, task);
}

/// Ignore tasks from a generation canceled by reset() or close().
fn codec_task_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Value>)> {
    let data = v8::Local::<v8::Array>::try_from(data).expect("codec task data");
    let target = data
        .get_index(scope, 0)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .expect("codec task target");
    let task_generation = data.get_index(scope, 1).expect("codec task generation");
    let generation = get_private_value(scope, target, GENERATION).expect("codec generation");
    if !generation.strict_equals(task_generation) || !has_state(scope, target, "configured") {
        return None;
    }
    Some((
        target,
        data.get_index(scope, 2).expect("codec task payload"),
    ))
}

fn configuration_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((target, _)) = codec_task_data(scope, args.data()) else {
        return;
    };
    let error = new_dom_exception_value(
        scope,
        "Video codec backends are not implemented.",
        "NotSupportedError",
    );
    close_with_error(scope, target, error);
}

fn close_with_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    error: v8::Local<'s, v8::Value>,
) {
    let callback = get_private_object(scope, target, ERROR).expect("codec error callback");
    close_codec(scope, target, error);
    invoke_callback(scope, callback, error, "WebCodecsErrorCallback");
}

fn invoke_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    carrier: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    name: &'static str,
) {
    let callback = V8TracedWebIdlCallbackFunction::from_object(carrier).prepare(scope);
    let relevant_context = callback.relevant_context(scope);
    let incumbent_context = callback.incumbent_context(scope);
    let callback = callback.callback(scope);
    let host = context_host_ptr_from_global_bridge(scope);
    let identity = host.and_then(|host| {
        unsafe { &*host }.window_execution_context_identity_for_access_check(relevant_context)
    });
    let arguments = [value];
    let invocation = CallbackInvocation::new(
        callback,
        v8::undefined(scope).into(),
        relevant_context,
        incumbent_context,
        true,
        "",
        &arguments,
        None,
    );
    let invocation = match host {
        Some(host) => invocation.with_execution_context_currentness(host, identity),
        None => invocation,
    };
    if let CallbackInvocationOutcome::Threw(report) = CallbackInvoker::invoke(
        scope,
        name,
        "WebCodecs callback threw",
        CallbackExceptionLogLevel::Debug,
        name,
        invocation,
    ) {
        if let Some(host) = host {
            report_event_callback_exception(
                scope,
                host,
                relevant_context,
                "codec",
                identity,
                None,
                &report,
            );
        } else {
            crate::worker::dispatch_current_worker_callback_exception(scope, *report);
        }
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
    if !require_state(scope, target, true) {
        return;
    }
    if accept_chunk_type(scope, target, parsed.chunk) {
        increment_queue(scope, target);
    }
}

fn accept_chunk_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    chunk: v8::Local<'s, v8::Object>,
) -> bool {
    if !get_private_value(scope, target, KEY_REQUIRED)
        .expect("codec key required")
        .is_true()
    {
        return true;
    }
    if !moli_webapi::encoded_chunk::is_key_chunk(scope, chunk) {
        throw_dom_exception_value(scope, "A key chunk is required.", "DataError");
        return false;
    }
    set_private_value(
        scope,
        target,
        KEY_REQUIRED,
        v8::Boolean::new(scope, false).into(),
    );
    true
}
fn encode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<EncodeArgs>(scope, &args) else {
        return;
    };
    if moli_webapi::video_frame::is_closed(scope, parsed.frame) {
        throw_type_error(scope, "The VideoFrame is closed.");
        return;
    }
    let target = target(scope, args.this());
    if require_state(scope, target, true) {
        increment_queue(scope, target);
    }
}
fn increment_queue<'s>(scope: &mut v8::PinScope<'s, '_>, target: v8::Local<'s, v8::Object>) {
    let size = queue_size(scope, target);
    set_queue_size(scope, target, size.saturating_add(1));
}

fn queue_size<'s>(scope: &mut v8::PinScope<'s, '_>, target: v8::Local<'s, v8::Object>) -> u32 {
    get_private_value(scope, target, QUEUE_SIZE)
        .expect("codec queue size")
        .uint32_value(scope)
        .expect("codec queue size number")
}

fn set_queue_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    size: u32,
) {
    set_private_value(
        scope,
        target,
        QUEUE_SIZE,
        v8::Integer::new_from_unsigned(scope, size).into(),
    );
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
    rv.set(resolver.get_promise(scope).into());
}

fn pending_flushes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Set> {
    v8::Local::try_from(get_private_value(scope, target, FLUSHES).expect("pending codec flushes"))
        .expect("native pending codec flush set")
}

fn begin_flush<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::PromiseResolver> {
    require_next_key_chunk(scope, target);
    let resolver = v8::PromiseResolver::new(scope).expect("codec flush resolver");
    pending_flushes(scope, target)
        .add(scope, resolver.into())
        .expect("pending codec flush");
    resolver
}

fn reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = target(scope, args.this());
    if !require_state(scope, target, false) {
        return;
    }
    let reason = new_dom_exception_value(scope, "VideoCodec was reset.", "AbortError");
    reset_codec(scope, target, reason);
}
fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = target(scope, args.this());
    if !require_state(scope, target, false) {
        return;
    }
    let reason = new_dom_exception_value(scope, "VideoCodec was closed.", "AbortError");
    close_codec(scope, target, reason);
}

fn close_codec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    reset_codec(scope, target, reason);
    set_private_value(scope, target, STATE, v8str(scope, "closed").into());
    release_callbacks(scope, target);
}
fn reset_codec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    set_private_value(scope, target, STATE, v8str(scope, "unconfigured").into());
    set_private_value(scope, target, GENERATION, v8::Object::new(scope).into());
    let pending = pending_flushes(scope, target);
    let flushes = pending.as_array(scope);
    pending.clear();
    for index in 0..flushes.length() {
        let resolver = flushes
            .get_index(scope, index)
            .map(private_resolver)
            .expect("VideoCodec flush resolver");
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
    }
    if queue_size(scope, target) != 0 {
        set_queue_size(scope, target, 0);
        schedule_dequeue(scope, target);
    }
}
fn release_callbacks<'s>(scope: &mut v8::PinScope<'s, '_>, target: v8::Local<'s, v8::Object>) {
    set_private_value(scope, target, ERROR, v8::null(scope).into());
    set_private_value(scope, target, OUTPUT, v8::null(scope).into());
}
fn schedule_dequeue<'s>(scope: &mut v8::PinScope<'s, '_>, target: v8::Local<'s, v8::Object>) {
    if get_private_value(scope, target, DEQUEUE_SCHEDULED)
        .expect("VideoCodec dequeue scheduled")
        .is_true()
    {
        return;
    }
    set_private_value(
        scope,
        target,
        DEQUEUE_SCHEDULED,
        v8::Boolean::new(scope, true).into(),
    );
    let context = target
        .get_creation_context(scope)
        .expect("VideoCodec owner realm");
    let scope = &mut v8::ContextScope::new(scope, context);
    let task = v8::Function::builder(dequeue_task)
        .data(target.into())
        .build(scope)
        .expect("VideoCodec dequeue task");
    queue_task(scope, task);
}
fn dequeue_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = v8::Local::<v8::Object>::try_from(args.data()).expect("VideoCodec dequeue target");

    let event = moli_webapi_declare::web_api_object(scope);
    let prototype =
        super::ensure_intrinsic_interface_prototype(scope, "Event").expect("Event prototype");
    let _ = event.set_prototype(scope, prototype.into());
    initialize_event_object(scope, event, "dequeue", false, false);
    super::mark_event_trusted(scope, event);
    media_queries::dispatch_simple_event_target_event(scope, target, "dequeue", event);
    set_private_value(
        scope,
        target,
        DEQUEUE_SCHEDULED,
        v8::Boolean::new(scope, false).into(),
    );
}

#[derive(WebApiObject)]
#[webapi(plain, enumerable)]
struct CodecSupport<'s> {
    #[webapi(data_property)]
    config: v8::Local<'s, v8::Object>,
    #[webapi(data_property)]
    supported: bool,
}
fn decoder_support<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DecoderArgs>(scope, &args) else {
        return;
    };
    if !parsed.config.is_valid(scope) {
        throw_type_error(scope, "Invalid VideoDecoderConfig.");
        return;
    }
    let config = parsed
        .config
        .to_js_snapshot(scope, SnapshotPrototype::Ordinary)
        .expect("VideoDecoder config snapshot");
    support(scope, config, false, rv);
}
fn encoder_support<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<EncoderArgs>(scope, &args) else {
        return;
    };
    if !parsed.config.is_valid() {
        throw_type_error(scope, "Invalid VideoEncoderConfig.");
        return;
    }
    let config = parsed
        .config
        .to_js_snapshot(scope, SnapshotPrototype::Ordinary)
        .expect("VideoEncoder config snapshot");
    support(scope, config, false, rv);
}
fn support<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    config: v8::Local<'s, v8::Object>,
    supported: bool,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let support = CodecSupport::new(config, supported)
        .bind(scope)
        .expect("VideoCodec support dictionary");
    let resolver = v8::PromiseResolver::new(scope).expect("VideoCodec support resolver");
    let data = v8::Array::new_with_elements(scope, &[resolver.into(), support.into()]);
    let task = v8::Function::builder(support_task)
        .data(data.into())
        .build(scope)
        .expect("VideoCodec support task");
    queue_task(scope, task);
    rv.set(resolver.get_promise(scope).into());
}
fn support_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let data = v8::Local::<v8::Array>::try_from(args.data()).expect("VideoCodec support task data");
    let resolver = data
        .get_index(scope, 0)
        .map(private_resolver)
        .expect("VideoCodec support resolver");
    let support = data.get_index(scope, 1).expect("VideoCodec support record");
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, support);
}

fn private_resolver<'s>(value: v8::Local<'s, v8::Value>) -> v8::Local<'s, v8::PromiseResolver> {
    let object = v8::Local::<v8::Object>::try_from(value).expect("private codec resolver object");
    // SAFETY: only PromiseResolver::new values enter these private task/codec
    // records. Neither author properties nor author Proxy targets are read.
    unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(object) }
}
