//! Control-thread node construction and processor registration in the worklet.

use super::*;
use crate::worker::audio_worklet::{
    CONSTRUCTOR_SLOT, PROCESS_SLOT, ProcessorConstruction, ProcessorError,
};
use moli_webapi::web_audio::{
    graph,
    worklet_param_map::{AudioParamDescriptor, NODE_PARAMETERS as PARAMETERS, ParameterData},
};
use moli_webapi_declare::WebApiValue;
use std::collections::HashSet;
use webidl::{SnapshotPrototype, WebIdlDictionarySerialize};

const PORT: &str = "__moliAudioWorkletNodePort";
const WORKER: &str = "__moliAudioWorkletNodeWorker";
const MODULE: &str = "__moliAudioWorkletProcessorModule";
const DESCRIPTORS: &str = "__moliAudioWorkletProcessorDescriptors";
const PENDING_CONSTRUCTIONS: &str = "__moliAudioWorkletPendingConstructions";

type ParamDescriptor = webidl::Dictionary<AudioParamDescriptor>;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioWorkletNode)]
struct NodeObject<'s> {
    #[webapi(slot = PORT)]
    port: v8::Local<'s, v8::Object>,
    #[webapi(slot = PARAMETERS)]
    parameters: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::AudioWorkletNode,
    signature,
    constructor_callback = constructor,
    constructor_length = 2,
    enumerable
)]
struct NodeTemplate {
    #[webapi(accessor_property, getter = node_property, data = v8str(scope, PORT))]
    port: (),
    #[webapi(accessor_property, getter = node_property, data = v8str(scope, PARAMETERS))]
    parameters: (),
    #[webapi(
        accessor_property = "onprocessorerror",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onprocessorerror"),
        setter_data = v8str(scope, "onprocessorerror")
    )]
    onprocessorerror: (),
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioWorkletNodeOptions", snapshot)]
struct NodeOptions<'s> {
    #[webidl(inherit)]
    node: node::AudioNodeOptions,
    #[webidl(default = 1)]
    number_of_inputs: u32,
    #[webidl(default = 1)]
    number_of_outputs: u32,
    #[webidl(sequence)]
    output_channel_count: Option<Vec<u32>>,
    #[webidl(converter = "raw")]
    parameter_data: Option<ParameterData>,
    #[webidl(converter = "raw")]
    processor_options: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioWorkletNode")]
struct ConstructorArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::BaseAudioContext)]
    context: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "dom_string16")]
    name: Vec<u16>,
    #[webidl(dictionary)]
    options: NodeOptions<'s>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ProcessorRegistration<'s> {
    #[webapi(slot = MODULE)]
    module: v8::Local<'s, v8::Object>,
    #[webapi(slot = DESCRIPTORS)]
    descriptors: v8::Local<'s, v8::Array>,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct RegisterMessage<'s> {
    #[webapi(data_property = "__moliAudioWorkletType")]
    kind: &'static str,
    name: v8::Local<'s, v8::String>,
    descriptors: v8::Local<'s, v8::Value>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioWorkletGlobalScope.registerProcessor")]
struct RegisterArgs<'s> {
    #[webidl(required, converter = "dom_string16")]
    name: Vec<u16>,
    #[webidl(required)]
    processor: v8::Local<'s, v8::Object>,
}

pub(in crate::context_bootstrap) fn build_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    NodeTemplate::build(scope)
}

fn node_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(node) = moli_webapi_declare::web_api_object_target(scope, args.this())
        && let Some(value) = get_private_value(scope, node, &slot)
    {
        rv.set(value);
    }
}

fn processor_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    v8::Local::<v8::Map>::try_from(get_private_value(
        scope,
        context,
        AUDIO_CONTEXT_PROCESSORS_SLOT,
    )?)
    .ok()
}

pub(super) fn receive_registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    module: v8::Local<'s, v8::Object>,
    message: v8::Local<'s, v8::Object>,
) -> Option<()> {
    let context = web_audio_object_slot(scope, module, AUDIO_WORKLET_MODULE_CONTEXT_SLOT)?;
    let processors = processor_map(scope, context)?;
    let name =
        v8::Local::<v8::String>::try_from(message.get(scope, v8str(scope, "name").into())?).ok()?;
    let descriptors =
        v8::Local::<v8::Array>::try_from(message.get(scope, v8str(scope, "descriptors").into())?)
            .ok()?;
    if !processors.has(scope, name.into())? {
        let entry = ProcessorRegistration::new(module, descriptors)
            .bind(scope)
            .ok()?;
        processors.set(scope, name.into(), entry.into())?;
    }
    Some(())
}

fn registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    name: v8::Local<'s, v8::String>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Array>)> {
    let entry =
        v8::Local::<v8::Object>::try_from(processor_map(scope, context)?.get(scope, name.into())?)
            .ok()?;
    let module = web_audio_object_slot(scope, entry, MODULE)?;
    if !audio_worklet_module_bool_slot(scope, module, AUDIO_WORKLET_MODULE_LOADED_SLOT) {
        return None;
    }
    Some((
        web_audio_object_slot(scope, module, AUDIO_WORKLET_MODULE_WORKER_SLOT)?,
        web_audio_array_slot(scope, entry, DESCRIPTORS)?,
    ))
}

fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "AudioWorkletNode requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    if initialize_node(scope, args.this(), parsed).is_some() {
        rv.set(args.this().into());
    }
}

fn initialize_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    parsed: ConstructorArgs<'s>,
) -> Option<()> {
    let name = v8::String::new_from_two_byte(scope, &parsed.name, v8::NewStringType::Normal)?;
    let context = parsed.context;
    let Some((worker, descriptors)) = registration(scope, context, name) else {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The processor name is not registered.",
        );
        return None;
    };

    let options = parsed.options;
    let pending = pending_constructions(scope, worker)?;
    let (port, processor_port) = new_message_channel_ports(scope)?;
    let id = message_ports::message_port_id_from_object(scope, port)?;
    let result = (|| {
        let parameters =
            build_parameters(scope, context, descriptors, options.parameter_data.as_ref())?;
        NodeObject::new(port, parameters)
            .initialize(scope, node)
            .expect("AudioWorkletNode declaration should initialize object");
        graph::initialize_node(scope, node, context);
        if !options.node.apply(scope, node) || !configure_ports(scope, node, &options) {
            return None;
        }
        let options_object = options.to_js_snapshot(scope, SnapshotPrototype::Ordinary)?;
        let (time, frame) = clock(scope, context);
        let payload = shared::structured_serialize_with_transfer_objects(
            scope,
            options_object.into(),
            vec![processor_port],
            "AudioWorkletNode",
        )?;
        let key = v8::BigInt::new_from_u64(scope, id);
        pending.set(scope, key.into(), node.into())?;
        set_private_value(scope, node, WORKER, worker.into());
        worker_host::queue_worker_task(
            scope,
            worker,
            crate::worker::WorkerMessage::AudioWorkletConstruct(Box::new(ProcessorConstruction {
                id,
                name: parsed.name,
                options: payload,
                time,
                frame,
            })),
        );
        graph::register_worklet(
            scope,
            context,
            node,
            id,
            options.output_channel_count.as_deref(),
        );
        Some(())
    })();
    if result.is_none() {
        message_ports::discard_message_port_channel(scope, id);
    }
    result
}

pub(super) fn worker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    web_audio_object_slot(scope, node, WORKER)
}

pub(super) fn initialize_pending_constructions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) {
    let pending = v8::Map::new(scope);
    set_private_value(scope, worker, PENDING_CONSTRUCTIONS, pending.into());
}

fn pending_constructions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    v8::Local::<v8::Map>::try_from(get_private_value(scope, worker, PENDING_CONSTRUCTIONS)?).ok()
}

pub(super) fn clear_pending_constructions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) {
    if let Some(pending) = pending_constructions(scope, worker) {
        pending.clear();
    }
}

pub(crate) fn receive_construction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
    id: crate::types::MessagePortId,
    error: Option<ProcessorError>,
) -> bool {
    let Some(pending) = pending_constructions(scope, worker) else {
        return false;
    };
    let key = v8::BigInt::new_from_u64(scope, id).into();
    let target = pending
        .get(scope, key)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let _ = pending.delete(scope, key);
    let (Some(target), Some(error)) = (target, error) else {
        return false;
    };
    dispatch_processor_error(scope, target, error)
}

pub(super) fn dispatch_processor_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    error: ProcessorError,
) -> bool {
    let Some(realm) = target.get_creation_context(scope) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Some(event) =
        moli_webapi::events::subclasses::error::construct_worklet_processor_error_event(
            scope,
            &error.message,
            error.filename,
            error.lineno,
            error.colno,
        )
    else {
        return false;
    };
    dispatch_simple_event_target_event(scope, target, "processorerror", event);
    true
}

fn build_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    descriptors: v8::Local<'s, v8::Array>,
    values: Option<&ParameterData>,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut params = Vec::with_capacity(descriptors.length() as usize);
    for index in 0..descriptors.length() {
        let value = descriptors.get_index(scope, index)?;
        params.push(convert::<ParamDescriptor>(scope, value)?);
    }
    if !validate_descriptors(scope, &params) {
        return None;
    }
    worklet_param_map::new(scope, context, &params, values)
}

fn configure_ports<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    options: &NodeOptions<'s>,
) -> bool {
    if options.number_of_inputs == 0 && options.number_of_outputs == 0 {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "AudioWorkletNode requires an input or output.",
        );
        return false;
    }
    if let Some(counts) = &options.output_channel_count {
        if counts
            .iter()
            .any(|count| !(1..=format::MAX_CHANNEL_COUNT).contains(count))
        {
            throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "Unsupported AudioWorkletNode output channel count.",
            );
            return false;
        }
        if counts.len() != options.number_of_outputs as usize {
            throw_dom_exception(
                scope,
                "IndexSizeError",
                1,
                "outputChannelCount must contain one entry per output.",
            );
            return false;
        }
    }
    node::set_port_counts(
        scope,
        node,
        options.number_of_inputs,
        options.number_of_outputs,
    );
    true
}

pub(super) fn clock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> (f64, f64) {
    let time = audio_context_current_time(scope, context);
    let frame = (time * audio_context_sample_rate(scope, context)).round();
    (time, frame)
}

/// Private entry points captured by the worker bootstrap before importing a module.
pub(crate) fn install_worker_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    let processors = v8::Map::new(scope);
    let register = v8::Function::builder(register_processor)
        .data(processors.into())
        .build(scope)
        .ok_or_else(|| anyhow::anyhow!("AudioWorklet processor registration function"))?;
    let lookup = v8::Function::builder(lookup_processor)
        .data(processors.into())
        .build(scope)
        .ok_or_else(|| anyhow::anyhow!("AudioWorklet processor lookup function"))?;
    let publish = v8::Function::new(scope, publish_worklet_message)
        .ok_or_else(|| anyhow::anyhow!("AudioWorklet control message function"))?;
    let set_constructor = v8::Function::new(scope, set_processor_constructor)
        .ok_or_else(|| anyhow::anyhow!("AudioWorklet constructor binding function"))?;
    for (name, function) in [
        ("__moliAudioWorkletRegister", register),
        ("__moliAudioWorkletLookup", lookup),
        ("__moliAudioWorkletPublish", publish),
        ("__moliAudioWorkletSetConstructor", set_constructor),
    ] {
        if global.create_data_property(scope, v8str(scope, name).into(), function.into())
            != Some(true)
        {
            anyhow::bail!("Could not install AudioWorklet processor helper {name}");
        }
    }
    Ok(())
}

fn set_processor_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let global = scope.get_current_context().global(scope);
    set_private_value(scope, global, CONSTRUCTOR_SLOT, args.get(0));
    set_private_value(scope, global, PROCESS_SLOT, args.get(1));
}

fn publish_worklet_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(state) = crate::worker::get_worker_state(scope) else {
        return;
    };
    if let Some(payload) = structured_serialize_value_for_post_message(
        scope,
        args.get(0),
        None,
        "AudioWorkletGlobalScope",
    ) {
        state.borrow().send_audio_worklet_message(payload);
    }
}

fn register_processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<RegisterArgs>(scope, &args) else {
        return;
    };
    let processor = parsed.processor;
    if !processor.is_callable() {
        throw_type_error(scope, "AudioWorklet processor must be a function.");
        return;
    }
    if parsed.name.is_empty() {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "AudioWorklet processor name cannot be empty.",
        );
        return;
    }
    let Some(name) = v8::String::new_from_two_byte(scope, &parsed.name, v8::NewStringType::Normal)
    else {
        return;
    };
    let processors =
        v8::Local::<v8::Map>::try_from(args.data()).expect("worklet processor registry");
    if duplicate_name(scope, processors, name) {
        return;
    }
    if !processor.is_constructor() {
        throw_type_error(scope, "AudioWorklet processor must be a constructor.");
        return;
    }
    let Some(prototype) = processor.get(scope, v8str(scope, "prototype").into()) else {
        return;
    };
    if !prototype.is_object() {
        throw_type_error(scope, "AudioWorklet processor prototype must be an object.");
        return;
    }
    let Some(value) = processor.get(scope, v8str(scope, "parameterDescriptors").into()) else {
        return;
    };
    let descriptors = if value.is_undefined() {
        webidl::Sequence(Vec::new())
    } else {
        let Some(descriptors) = convert::<webidl::Sequence<ParamDescriptor>>(scope, value) else {
            return;
        };
        descriptors
    };
    if !validate_descriptors(scope, &descriptors.0) || duplicate_name(scope, processors, name) {
        return;
    }
    let Some(descriptors) = descriptors.to_v8_value(scope) else {
        return;
    };
    let message = RegisterMessage::new("processor-registered", name, descriptors)
        .bind(scope)
        .expect("AudioWorklet processor registration message");
    if processors
        .set(scope, name.into(), processor.into())
        .is_some()
    {
        rv.set(message.into());
    }
}

fn duplicate_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    processors: v8::Local<'s, v8::Map>,
    name: v8::Local<'s, v8::String>,
) -> bool {
    if processors.has(scope, name.into()) != Some(true) {
        return false;
    }
    throw_dom_exception(
        scope,
        "NotSupportedError",
        9,
        "AudioWorklet processor name is already registered.",
    );
    true
}

fn lookup_processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let processors =
        v8::Local::<v8::Map>::try_from(args.data()).expect("worklet processor registry");
    if let Some(processor) = processors.get(scope, args.get(0)) {
        rv.set(processor);
    }
}

fn convert<'s, T>(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) -> Option<T>
where
    T: webidl::WebIdlConverter<'s>,
    T::Options: Default,
{
    webidl::convert(
        scope,
        value,
        webidl::Context::member("AudioWorkletProcessor", "parameterDescriptors"),
    )
    .map_err(|error| webidl::throw_error(scope, &error))
    .ok()
}

fn validate_descriptors(scope: &mut v8::PinScope<'_, '_>, descriptors: &[ParamDescriptor]) -> bool {
    let mut names = HashSet::with_capacity(descriptors.len());
    for webidl::Dictionary(descriptor) in descriptors {
        if !names.insert(&descriptor.name) {
            throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "Duplicate AudioWorklet parameter name.",
            );
            return false;
        }
        if !(descriptor.min_value <= descriptor.default_value
            && descriptor.default_value <= descriptor.max_value)
        {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "AudioWorklet parameter default is outside its range.",
            );
            return false;
        }
    }
    true
}
