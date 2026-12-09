//! Shared AudioNode bindings and native channel metadata for the partial backend.

use super::*;
use moli_webapi_declare::WebApiInstance;

const INPUT_COUNT: &str = "__moliAudioNodeInputCount";
const OUTPUT_COUNT: &str = "__moliAudioNodeOutputCount";
const CHANNEL_COUNT: &str = "__moliAudioNodeChannelCount";
const CHANNEL_MODE: &str = "__moliAudioNodeChannelMode";
const INTERPRETATION: &str = "__moliAudioNodeChannelInterpretation";
const SCRIPT_PROCESSOR_BUFFER_SIZE: &str = "__moliScriptProcessorBufferSize";
const SCRIPT_PROCESSOR_OUTPUT_CHANNELS: &str = "__moliScriptProcessorOutputChannels";

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioNodeOptions", snapshot)]
pub struct AudioNodeOptions {
    channel_count: Option<u32>,
    #[webidl(converter = "enum")]
    channel_count_mode: Option<ChannelCountMode>,
    #[webidl(converter = "enum")]
    channel_interpretation: Option<ChannelInterpretation>,
}

pub(super) fn constructor_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !args.is_construct_call() {
        throw_type_error(scope, "Audio node constructors require the new operator.");
        return None;
    }
    let context = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let Some(context) = context
        .filter(|context| web_api_interfaces::BaseAudioContext::is_instance(scope, *context))
    else {
        throw_type_error(scope, "Audio node constructors require a BaseAudioContext.");
        return None;
    };
    Some(context)
}

pub fn apply_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    options: AudioNodeOptions,
) -> bool {
    options.apply(scope, node)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioNode, enumerable, signature)]
struct AudioNodePrototypeDeclaration {
    #[webapi(method, length = 1, callback = audio_node_connect_callback)]
    connect: (),
    #[webapi(method, length = 0, callback = audio_node_disconnect_callback)]
    disconnect: (),
    #[webapi(accessor_property, getter = context_getter)]
    context: (),
    #[webapi(accessor_property, getter = metadata_getter, data = v8str(scope, INPUT_COUNT))]
    number_of_inputs: (),
    #[webapi(accessor_property, getter = metadata_getter, data = v8str(scope, OUTPUT_COUNT))]
    number_of_outputs: (),
    #[webapi(accessor_property, getter = channel_count_getter, resolved_setter = channel_count_setter)]
    channel_count: (),
    #[webapi(accessor_property, getter = metadata_getter, resolved_setter = channel_mode_setter, data = v8str(scope, CHANNEL_MODE))]
    channel_count_mode: (),
    #[webapi(accessor_property, getter = metadata_getter, setter = interpretation_setter, data = v8str(scope, INTERPRETATION))]
    channel_interpretation: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioDestinationNode, enumerable, signature)]
struct DestinationPrototypeDeclaration {
    #[webapi(accessor_property, getter = max_channel_count_getter)]
    max_channel_count: (),
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "AudioNode" => {
            AudioNodePrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "AudioDestinationNode" => {
            DestinationPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

pub fn set_port_counts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    inputs: u32,
    outputs: u32,
) {
    set_web_audio_number_slot(scope, node, INPUT_COUNT, f64::from(inputs));
    set_web_audio_number_slot(scope, node, OUTPUT_COUNT, f64::from(outputs));
}

pub fn initialize<'s>(scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) {
    let instance = WebApiInstance::from_object(scope, node);
    let source = instance.is_some_and(|i| {
        i.implements(
            scope,
            web_api_interfaces::AudioScheduledSourceNode::DESCRIPTOR,
        ) || i.implements(
            scope,
            web_api_interfaces::MediaElementAudioSourceNode::DESCRIPTOR,
        )
    });
    let destination = instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::AudioDestinationNode::DESCRIPTOR));
    let clamped = instance.is_some_and(|i| has_stereo_channel_limit(scope, i));
    let mode = if destination {
        "explicit"
    } else if clamped {
        "clamped-max"
    } else {
        "max"
    };
    initialize_metadata(scope, node, u32::from(!source), 2, mode);
}

pub(super) fn initialize_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    inputs: u32,
    channels: u32,
    mode: &'static str,
) {
    // The destination also exposes its mixed input on output zero.
    set_port_counts(scope, node, inputs, 1);
    set_web_audio_number_slot(scope, node, CHANNEL_COUNT, f64::from(channels));
    set_private_value(scope, node, CHANNEL_MODE, v8str(scope, mode).into());
    set_private_value(scope, node, INTERPRETATION, v8str(scope, "speakers").into());
    crate::event_target::initialize_simple_event_target(scope, node);
}

pub enum ChannelLayout {
    Merger(u32),
    Splitter(u32),
}

pub fn initialize_channel_layout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    layout: ChannelLayout,
) {
    let (inputs, outputs, channels, interpretation) = match layout {
        ChannelLayout::Merger(count) => (count, 1, 1, "speakers"),
        ChannelLayout::Splitter(count) => (1, count, count, "discrete"),
    };
    set_port_counts(scope, node, inputs, outputs);
    set_web_audio_number_slot(scope, node, CHANNEL_COUNT, f64::from(channels));
    set_private_value(scope, node, CHANNEL_MODE, v8str(scope, "explicit").into());
    set_private_value(
        scope,
        node,
        INTERPRETATION,
        v8str(scope, interpretation).into(),
    );
}

pub fn initialize_script_processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    buffer_size: u32,
    inputs: u32,
    outputs: u32,
) {
    set_web_audio_number_slot(scope, node, CHANNEL_COUNT, f64::from(inputs));
    set_private_value(scope, node, CHANNEL_MODE, v8str(scope, "explicit").into());
    set_web_audio_number_slot(
        scope,
        node,
        SCRIPT_PROCESSOR_BUFFER_SIZE,
        f64::from(buffer_size),
    );
    set_web_audio_number_slot(
        scope,
        node,
        SCRIPT_PROCESSOR_OUTPUT_CHANNELS,
        f64::from(outputs),
    );
}

pub fn script_processor_buffer_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<usize> {
    web_audio_number_slot(scope, node, SCRIPT_PROCESSOR_BUFFER_SIZE).map(|size| size as usize)
}

pub(super) fn script_processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<dsp::ScriptProcessor> {
    let size = script_processor_buffer_size(scope, node)?;
    let input = web_audio_number_slot(scope, node, CHANNEL_COUNT)? as usize;
    let output = web_audio_number_slot(scope, node, SCRIPT_PROCESSOR_OUTPUT_CHANNELS)? as usize;
    Some(dsp::ScriptProcessor::new(size, input, output))
}

pub fn input_count<'s>(scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) -> u32 {
    web_audio_number_slot(scope, node, INPUT_COUNT).unwrap_or(0.0) as u32
}

pub fn output_count<'s>(scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) -> u32 {
    web_audio_number_slot(scope, node, OUTPUT_COUNT).unwrap_or(0.0) as u32
}

pub(super) fn render_channels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    destination_count: Option<usize>,
) -> dsp::Channels {
    let count = destination_count.unwrap_or_else(|| {
        web_audio_number_slot(scope, node, CHANNEL_COUNT).expect("Audio node channel count")
            as usize
    });
    let mode = get_private_value(scope, node, CHANNEL_MODE)
        .expect("Audio node channel mode")
        .to_rust_string_lossy(scope);
    let mode = match mode.as_str() {
        "explicit" => dsp::ChannelMode::Explicit,
        "clamped-max" => dsp::ChannelMode::ClampedMax,
        _ => dsp::ChannelMode::Max,
    };
    let speakers = get_private_value(scope, node, INTERPRETATION)
        .is_some_and(|value| value.strict_equals(v8str(scope, "speakers").into()));
    dsp::Channels {
        count,
        mode,
        speakers,
    }
}

fn fixed_channel_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<u32> {
    if instance.implements(scope, web_api_interfaces::ChannelMergerNode::DESCRIPTOR) {
        Some(1)
    } else if instance.implements(scope, web_api_interfaces::ChannelSplitterNode::DESCRIPTOR) {
        Some(output_count(scope, instance.target()))
    } else if script_processor_buffer_size(scope, instance.target()).is_some() {
        web_audio_number_slot(scope, instance.target(), CHANNEL_COUNT).map(|count| count as u32)
    } else {
        None
    }
}

fn context_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(context) = graph::node_context(scope, args.this()) {
        rv.set(context.into());
    }
}

fn metadata_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(value) = get_private_value(scope, args.this(), &slot) {
        rv.set(value);
    }
}

fn offline_destination_channel_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<f64> {
    if !instance.implements(scope, web_api_interfaces::AudioDestinationNode::DESCRIPTOR) {
        return None;
    }
    offline_channel_count(scope, instance.target())
}

fn offline_channel_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    destination: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let context = graph::node_context(scope, destination)?;
    web_audio_number_slot(scope, context, OFFLINE_AUDIO_CHANNEL_COUNT_SLOT)
}

fn channel_count_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(count) = get_private_value(scope, args.this(), CHANNEL_COUNT) {
        rv.set(count);
    }
}

fn max_channel_count_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    // The partial realtime backend currently advertises two channels.
    let count = offline_channel_count(scope, args.this()).unwrap_or(2.0);
    rv.set(v8::Number::new(scope, count).into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.channelCount")]
struct ChannelCountArgs {
    #[webidl(required)]
    value: u32,
}

fn channel_count_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ChannelCountArgs>(scope, &args) else {
        return;
    };
    set_channel_count(scope, instance, parsed.value);
}

fn has_stereo_channel_limit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> bool {
    instance.implements(
        scope,
        web_api_interfaces::DynamicsCompressorNode::DESCRIPTOR,
    ) || instance.implements(scope, web_api_interfaces::StereoPannerNode::DESCRIPTOR)
        || instance.implements(scope, web_api_interfaces::PannerNode::DESCRIPTOR)
        || instance.implements(scope, web_api_interfaces::ConvolverNode::DESCRIPTOR)
}

fn set_channel_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    value: u32,
) -> bool {
    if let Some(count) = fixed_channel_count(scope, instance) {
        if value != count {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The channel count of this node is fixed.",
            );
        }
        return value == count;
    }
    if let Some(count) = offline_destination_channel_count(scope, instance) {
        if f64::from(value) != count {
            throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "Offline destination channel count cannot be changed.",
            );
        }
        return f64::from(value) == count;
    }
    if value == 0 {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Audio nodes require at least one channel.",
        );
        return false;
    }
    if instance.implements(scope, web_api_interfaces::AudioDestinationNode::DESCRIPTOR) && value > 2
    {
        throw_dom_exception(
            scope,
            "IndexSizeError",
            1,
            "Destination channel count exceeds the backend limit.",
        );
        return false;
    }
    if value > format::MAX_CHANNEL_COUNT || (has_stereo_channel_limit(scope, instance) && value > 2)
    {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Audio node channel count exceeds its limit.",
        );
        return false;
    }
    set_web_audio_number_slot(scope, instance.target(), CHANNEL_COUNT, f64::from(value));
    true
}

#[derive(Clone, Copy, webidl::WebIdlEnum)]
#[webidl(name = "ChannelCountMode")]
pub enum ChannelCountMode {
    #[webidl(token = "max")]
    Max,
    #[webidl(token = "clamped-max")]
    ClampedMax,
    #[webidl(token = "explicit")]
    Explicit,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.channelCountMode")]
struct ChannelModeArgs {
    #[webidl(required)]
    value: String,
}

fn channel_mode_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ChannelModeArgs>(scope, &args) else {
        return;
    };
    // Enum attribute setters convert to DOMString and ignore unknown tokens;
    // enum operation arguments instead throw on an unknown token.
    let Some(value) = <ChannelCountMode as webidl::WebIdlEnum>::parse_token(&parsed.value) else {
        return;
    };
    set_channel_mode(scope, instance, value);
}

fn set_channel_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    value: ChannelCountMode,
) -> bool {
    if (fixed_channel_count(scope, instance).is_some()
        || offline_destination_channel_count(scope, instance).is_some())
        && !matches!(value, ChannelCountMode::Explicit)
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "This audio node requires explicit channel count mode.",
        );
        return false;
    }
    if has_stereo_channel_limit(scope, instance) && matches!(value, ChannelCountMode::Max) {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "This audio node does not support max channel count mode.",
        );
        return false;
    }
    let value = match value {
        ChannelCountMode::Max => "max",
        ChannelCountMode::ClampedMax => "clamped-max",
        ChannelCountMode::Explicit => "explicit",
    };
    set_private_value(
        scope,
        instance.target(),
        CHANNEL_MODE,
        v8str(scope, value).into(),
    );
    true
}

#[derive(Clone, Copy, webidl::WebIdlEnum)]
#[webidl(name = "ChannelInterpretation")]
pub enum ChannelInterpretation {
    #[webidl(token = "speakers")]
    Speakers,
    #[webidl(token = "discrete")]
    Discrete,
}

impl AudioNodeOptions {
    pub fn apply<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        node: v8::Local<'s, v8::Object>,
    ) -> bool {
        if self.channel_count.is_some() || self.channel_count_mode.is_some() {
            let Some(instance) = WebApiInstance::from_object(scope, node) else {
                return false;
            };
            if let Some(count) = self.channel_count
                && !set_channel_count(scope, instance, count)
            {
                return false;
            }
            if let Some(mode) = self.channel_count_mode
                && !set_channel_mode(scope, instance, mode)
            {
                return false;
            }
        }
        if let Some(interpretation) = self.channel_interpretation
            && !set_interpretation(scope, node, interpretation)
        {
            return false;
        }
        true
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.channelInterpretation")]
struct InterpretationArgs {
    #[webidl(required)]
    value: String,
}

fn interpretation_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<InterpretationArgs>(scope, &args) else {
        return;
    };
    let Some(value) = <ChannelInterpretation as webidl::WebIdlEnum>::parse_token(&parsed.value)
    else {
        return;
    };
    set_interpretation(scope, args.this(), value);
}

fn set_interpretation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    value: ChannelInterpretation,
) -> bool {
    if web_api_interfaces::ChannelSplitterNode::is_instance(scope, node)
        && !matches!(value, ChannelInterpretation::Discrete)
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "A channel splitter requires discrete channel interpretation.",
        );
        return false;
    }
    let value = match value {
        ChannelInterpretation::Speakers => "speakers",
        ChannelInterpretation::Discrete => "discrete",
    };
    set_private_value(scope, node, INTERPRETATION, v8str(scope, value).into());
    true
}
