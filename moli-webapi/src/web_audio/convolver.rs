//! ConvolverNode control state and native impulse-response acquisition.

use super::*;
use webidl::WebIdlDictionary;

const BUFFER: &str = "__moliConvolverBuffer";
const NORMALIZE: &str = "__moliConvolverNormalize";
const ACQUIRED_CONTENT: &str = "__moliConvolverAcquiredContent";
const ACQUIRED_NORMALIZE: &str = "__moliConvolverAcquiredNormalize";
const RESPONSE_REVISION: &str = "__moliConvolverResponseRevision";

#[cfg(feature = "audio-ext")]
pub(super) fn realtime_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    rate: f64,
) -> dsp::realtime::Processor {
    // Bound the cost of partitioned convolution on the device thread.
    let mut budget = (rate * 10.0) as usize;
    let Some(channels) = web_audio_array_slot(scope, node, ACQUIRED_CONTENT)
        .and_then(|content| buffer::render_channels(scope, content, &mut budget, None).ok())
    else {
        return dsp::realtime::Processor::Silent;
    };
    let normalize = get_private_value(scope, node, ACQUIRED_NORMALIZE)
        .is_some_and(|value| value.boolean_value(scope));
    dsp::realtime::Processor::convolver(channels, normalize, rate)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ConvolverNode, enumerable)]
struct PrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = buffer_setter, data = v8str(scope, BUFFER))]
    buffer: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = normalize_setter, data = v8str(scope, NORMALIZE))]
    normalize: (),
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    PrototypeDeclaration::initialize_prototype_template(scope, template.prototype_template(scope));
}

#[derive(Default)]
struct Options<'s> {
    node: node::AudioNodeOptions,
    buffer: Option<v8::Local<'s, v8::Object>>,
    disable_normalization: bool,
}

fn parse_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<Options<'s>, webidl::WebIdlError> {
    let mut options = Options::default();
    let Some(object) =
        webidl::dictionary_value(value, webidl::Context::argument("ConvolverNode", 2))?
    else {
        return Ok(options);
    };
    options.node = node::AudioNodeOptions::parse_dictionary(scope, object)?;
    let context = webidl::Context::member("ConvolverOptions", "buffer");
    if let Some(value) = webidl::property_result(scope, object, "buffer", context)? {
        options.buffer = buffer::nullable_value(scope, value, context)?;
    }
    options.disable_normalization = webidl::optional_member_or::<webidl::Boolean>(
        scope,
        object,
        "disableNormalization",
        webidl::Context::member("ConvolverOptions", "disableNormalization"),
        webidl::Boolean(false),
    )?
    .0;
    Ok(options)
}

fn set_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    value: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let content: v8::Local<v8::Value> = if let Some(buffer) = value {
        let context =
            graph::node_context(scope, node).expect("ConvolverNode should have a context");
        // Read native metadata, so overriding public getters cannot bypass the
        // channel/rate constraints or execute author code during configuration.
        if !matches!(buffer::channel_count(scope, buffer), 1 | 2 | 4)
            || buffer::sample_rate(scope, buffer) != audio_context_sample_rate(scope, context)
        {
            throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "The impulse response needs 1, 2 or 4 channels and the context sample rate.",
            );
            return false;
        }
        buffer::acquire(scope, buffer).into()
    } else {
        v8::null(scope).into()
    };
    let normalize = get_private_value(scope, node, NORMALIZE)
        .expect("ConvolverNode should have normalization state");
    set_private_value(scope, node, ACQUIRED_NORMALIZE, normalize);
    set_private_value(scope, node, ACQUIRED_CONTENT, content);
    let revision = web_audio_number_slot(scope, node, RESPONSE_REVISION).unwrap_or(0.0);
    set_web_audio_number_slot(scope, node, RESPONSE_REVISION, revision + 1.0);
    let value = value.map_or_else(|| v8::null(scope).into(), Into::into);
    set_private_value(scope, node, BUFFER, value);
    true
}

fn initialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
    options: Options<'s>,
) -> bool {
    graph::initialize_node(scope, node, context);
    if !node::apply_options(scope, node, options.node) {
        return false;
    }
    // Construction applies normalization before acquiring the response.
    set_private_value(
        scope,
        node,
        NORMALIZE,
        v8::Boolean::new(scope, !options.disable_normalization).into(),
    );
    set_buffer(scope, node, options.buffer)
}

pub(super) fn render_convolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    remaining_samples: &mut usize,
    cache: Option<(u32, &mut buffer::RenderChannelCache)>,
) -> Result<dsp::Processor, dsp::RenderError> {
    let Some(acquired) = web_audio_array_slot(scope, node, ACQUIRED_CONTENT)
        .filter(|acquired| acquired.length() != 0)
    else {
        return Ok(dsp::Processor::Silent);
    };
    let impulse = buffer::render_channels(scope, acquired, remaining_samples, cache)?;
    let normalize = get_private_value(scope, node, ACQUIRED_NORMALIZE)
        .is_some_and(|value| value.boolean_value(scope));
    let revision = web_audio_number_slot(scope, node, RESPONSE_REVISION)
        .expect("Acquired impulse response revision") as u64;
    Ok(dsp::Processor::Convolver(Box::new(dsp::Convolver::new(
        impulse, normalize, revision,
    ))))
}

pub fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "ConvolverNode requires new.");
        return;
    }
    let context = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let Some(context) = context
        .filter(|context| web_api_interfaces::BaseAudioContext::is_instance(scope, *context))
    else {
        throw_type_error(scope, "ConvolverNode requires a BaseAudioContext.");
        return;
    };
    let options = match parse_options(scope, args.get(1)) {
        Ok(options) => options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    web_api_interfaces::initialize(scope, args.this(), "ConvolverNode")
        .expect("ConvolverNode brand should initialize");
    if initialize(scope, args.this(), context, options) {
        rv.set(args.this().into());
    }
}

pub fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let realm = instance
        .target()
        .get_creation_context(scope)
        .expect("Audio context should have a creation realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Ok(node) = web_api_interfaces::ConvolverNode::DESCRIPTOR.new_instance(scope) else {
        return;
    };
    if initialize(scope, node, instance.target(), Options::default()) {
        rv.set(node.into());
    }
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(value) = get_private_value(scope, instance.target(), &slot) {
        rv.set(value);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ConvolverNode.buffer")]
struct BufferArgs<'s> {
    #[webidl(required, with = buffer_value)]
    value: Option<v8::Local<'s, v8::Object>>,
}

fn buffer_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Option<v8::Local<'s, v8::Object>>, webidl::WebIdlError> {
    buffer::nullable_value(
        scope,
        args.get(index),
        webidl::Context::argument("ConvolverNode.buffer", 1),
    )
}

fn buffer_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<BufferArgs>(scope, &args) else {
        return;
    };
    set_buffer(scope, instance.target(), parsed.value);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ConvolverNode.normalize")]
struct NormalizeArgs {
    #[webidl(required)]
    value: bool,
}

fn normalize_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<NormalizeArgs>(scope, &args) else {
        return;
    };
    set_private_value(
        scope,
        instance.target(),
        NORMALIZE,
        v8::Boolean::new(scope, parsed.value).into(),
    );
}
